//! A real checkout has exactly one outstanding job. Git owns the index and refs.
//! Only complete snapshots replace the repository state shown in the window.
pub mod actions;
mod command;
#[cfg(test)]
pub mod fixture;
pub mod read;
#[cfg(test)]
pub(crate) mod tests;
mod worktree;

use crate::state::*;
pub use command::{git, run};
use rune::{El, Tx};
use std::path::{Path, PathBuf};
use std::thread::JoinHandle;

pub type Result<T> = std::result::Result<T, String>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub root: PathBuf,
    pub branch: String,
    pub head: String,
    pub remote: Option<String>,
    pub upstream: Option<String>,
    pub stamp: String,
    pub detached: bool,
}
#[derive(Clone, Debug)]
pub struct Entry {
    pub path: String,
    pub status: FileStatus,
    pub staged: Option<FileDiff>,
    pub unstaged: Option<FileDiff>,
    pub original: Option<String>,
    pub conflict: bool,
}
#[derive(Clone, Debug)]
pub struct Snapshot {
    pub target: Target,
    pub branches: Vec<Branch>,
    pub current: usize,
    pub changes: Vec<Entry>,
    pub commits: Vec<Commit>,
    pub tags: Vec<Tag>,
    pub stashes: Vec<Stash>,
    pub merge: Option<MergeInProgress>,
    pub name: String,
    pub email: String,
}
#[derive(Clone, Debug)]
pub enum Action {
    Stage(Vec<String>),
    Unstage(Vec<String>),
    Discard(String),
    Ignore(String),
    Commit(String),
    Identity(String, String),
    Fetch,
    Push,
    Pull,
    Publish,
    Create(String),
    Switch(String),
    Rename(String, String),
    Delete(String),
    Merge(String),
    Undo(String),
    Revert(String),
    Stash,
    Apply(usize),
    Pop(usize),
    Drop(usize),
    Tag(String, String, String),
    PushTag(String),
    DeleteTag(String),
    Resolve(ConflictFile),
    Continue,
    Abort,
}

use crate::{ui, views};
use rune_kit::Kit;
use std::collections::HashMap;
pub use worktree::{Open, expand, safe_clone_url};

#[derive(Default)]
pub struct Workspace {
    pub target: Option<Target>,
    pub entries: Vec<Entry>,
    pub separate: bool,
    pub progress: Option<&'static str>,
    pub confirmation: Option<(Action, String)>,
    pub opening: bool,
    pub error: Option<String>,
    pub paths: HashMap<usize, PathBuf>,
    job: Option<JoinHandle<Reply>>,
    demo: Option<Box<State>>,
    drafts: HashMap<PathBuf, Drafts>,
    patch: Option<(String, Result<()>)>,
    startup: Option<PathBuf>,
    /// Per-commit file stats for History cards, by SHA, for the checkout at `stats_root`.
    /// A commit's files never change, so refreshes keep them and read only new commits.
    stats: HashMap<String, Vec<FileStat>>,
    stats_root: Option<PathBuf>,
    /// The batch being read: checkout, requested SHAs, worker. Separate from `job` so it
    /// never makes the workspace busy or blocks a Git operation.
    stats_job: Option<StatsJob>,
    /// A batch failed: stop reading until the next refresh (cards just omit their stats).
    stats_failed: bool,
}

type StatsJob = (PathBuf, Vec<String>, JoinHandle<Result<HashMap<String, Vec<FileStat>>>>);

/// Commits whose stats one worker run reads.
const STATS_BATCH: usize = 100;

struct Drafts {
    summary: String,
    description: String,
    wiki: Vec<AutoWikiPage>,
    wiki_ui: views::autowiki::AutoWikiUi,
}

enum Reply {
    Open(Result<Snapshot>),
    Refresh(Result<Snapshot>, Option<(Action, Result<()>)>),
    Patch(String, Result<Vec<FileDiff>>),
}

impl Workspace {
    pub(crate) fn demo(&self) -> Option<&State> {
        self.demo.as_deref()
    }

    pub fn patch_status(&self, sha: &str) -> Option<&Result<()>> {
        self.patch
            .as_ref()
            .filter(|(id, _)| id == sha)
            .map(|(_, status)| status)
    }

    pub fn busy(&self) -> bool {
        self.job.is_some()
    }

    /// History is reading commit stats in the background (never blocks Git operations).
    #[cfg(test)]
    pub fn reading_stats(&self) -> bool {
        self.stats_job.is_some()
    }

    pub fn init(repos: &mut Vec<Repo>) -> Self {
        let mut this = Self::default();
        if let Some(dir) = crate::theme::store::config_dir() {
            this.separate =
                std::fs::read_to_string(dir.join("staging")).is_ok_and(|v| v.trim() == "separate");
            if let Ok(bytes) = std::fs::read(dir.join("repositories.json"))
                && let Ok(paths) = serde_json::from_slice::<Vec<PathBuf>>(&bytes)
            {
                for root in paths {
                    this.register(repos, &root);
                }
            }
            this.startup = std::env::var_os("SLICE_OPEN_REPO").map(PathBuf::from);
        }
        this
    }

    fn register(&mut self, repos: &mut Vec<Repo>, path: &Path) -> usize {
        if let Some((&i, _)) = self.paths.iter().find(|(_, p)| **p == path) {
            return i;
        }
        let i = repos.len();
        repos.push(Repo {
            name: path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            owner: "Local repository".into(),
            host: "local".into(),
        });
        self.paths.insert(i, path.to_owned());
        i
    }

    pub fn set_separate(&mut self, separate: bool) {
        self.separate = separate;
        if let Some(dir) = crate::theme::store::config_dir() {
            let _ = std::fs::create_dir_all(&dir);
            let _ = std::fs::write(
                dir.join("staging"),
                if separate { "separate" } else { "checkboxes" },
            );
        }
    }

    fn start(
        &mut self,
        label: &'static str,
        tx: &mut Tx,
        job: impl FnOnce() -> Reply + Send + 'static,
    ) {
        self.progress = Some(label);
        self.error = None;
        self.job = Some(std::thread::spawn(job));
        tx.wake_at(tx.clock() + 0.03);
    }
}

fn ready(s: &mut State, tx: &mut Tx) -> bool {
    if s.local.busy()
        || s.github.busy()
        || s.github.live.is_some()
        || s.github.dialog.is_some()
        || s.op.is_some()
        || s.local.confirmation.is_some()
    {
        s.toast("Finish the current operation first", true, tx);
        return false;
    }
    true
}

pub fn open(s: &mut State, source: Open, tx: &mut Tx) {
    if !ready(s, tx) {
        return;
    }
    let expected = match &source {
        Open::Existing(path) if s.local.paths.values().any(|p| p == path) => Some(path.clone()),
        _ => None,
    };
    s.local.opening = true;
    s.local.start("Opening repository…", tx, move || {
        Reply::Open(source.prepare().and_then(|path| match expected {
            Some(root) => reload(&root),
            None => read::snapshot(&path),
        }))
    });
}

pub fn select(s: &mut State, i: usize, tx: &mut Tx) {
    if i >= s.repos.len() || !ready(s, tx) {
        return;
    }
    if let Some(path) = s.local.paths.get(&i) {
        open(s, Open::Existing(path.clone()), tx);
    } else {
        save_draft(s);
        if let Some(demo) = s.local.demo.take() {
            let mut local = std::mem::take(&mut s.local);
            let (name, email) = (
                demo.settings.git_name.clone(),
                demo.settings.git_email.clone(),
            );
            let mut settings = s.settings.clone();
            settings.git_name = name;
            settings.git_email = email;
            let repos = std::mem::take(&mut s.repos);
            let accounts = std::mem::take(&mut s.accounts);
            *s = *demo;
            s.accounts = accounts;
            s.settings = settings;
            s.repos = repos;
            local.target = None;
            local.entries.clear();
            local.error = None;
            s.local = local;
        }
        s.active_repo = i;
        s.route = Route::Changes;
        s.toast(
            format!("Switched to demo · {}", s.repo().full_name()),
            false,
            tx,
        );
    }
}

fn save_draft(s: &mut State) {
    if let Some(t) = &s.local.target {
        s.local.drafts.insert(
            t.root.clone(),
            Drafts {
                summary: s.changes_ui.summary.text.clone(),
                description: s.changes_ui.description.text.clone(),
                wiki: std::mem::take(&mut s.autowiki),
                wiki_ui: std::mem::take(&mut s.autowiki_ui),
            },
        );
    }
}

fn activate(s: &mut State, root: &Path) {
    save_draft(s);
    let mut local = std::mem::take(&mut s.local);
    let mut fresh = State::new();
    fresh.accounts = std::mem::take(&mut s.accounts);
    fresh.settings = s.settings.clone();
    fresh.diff_mode = s.diff_mode;
    fresh.sidebar_visible = s.sidebar_visible;
    fresh.repos = s.repos.clone();
    fresh.active_repo = local.register(&mut fresh.repos, root);
    fresh.pull_requests.clear();
    fresh.autowiki.clear();
    fresh.last_fetched = "".into();
    fresh.github.path = rune::TextEdit::new(root.to_string_lossy());
    if let Some(draft) = local.drafts.remove(root) {
        fresh.changes_ui.summary = rune::TextEdit::new(&draft.summary);
        fresh.changes_ui.description = rune::TextEdit::new(&draft.description);
        fresh.autowiki = draft.wiki;
        fresh.autowiki_ui = draft.wiki_ui;
    }
    if let Some(dir) = crate::theme::store::config_dir() {
        let paths: Vec<_> = (0..fresh.repos.len())
            .filter_map(|i| local.paths.get(&i))
            .collect();
        if let Ok(data) = serde_json::to_vec(&paths) {
            let _ = std::fs::create_dir_all(&dir);
            let _ = std::fs::write(dir.join("repositories.json"), data);
        }
    }
    let mut previous = std::mem::replace(s, fresh);
    if local.demo.is_none() {
        previous.add_repo_ui = Default::default();
        previous.sidebar_ui.repo_picker.close();
        local.demo = Some(Box::new(previous));
    }
    s.local = local;
}

fn replace(s: &mut State, snap: Snapshot) {
    let branch = s.branch().name.clone();
    let changing = s.local.target.is_none() || branch != snap.target.branch;
    let previous_merge = s.merge.is_some();
    let selected = if let Route::Branch(i) = s.route {
        s.branches.get(i).map(|b| b.name.clone())
    } else {
        None
    };
    s.local.confirmation = None;
    s.local.target = Some(snap.target);
    s.branches = snap.branches;
    s.current_branch = snap.current;
    s.commits = snap.commits;
    if s.local.stats_root.as_deref() != s.local.target.as_ref().map(|t| t.root.as_path()) {
        s.local.stats.clear();
        s.local.stats_root = s.local.target.as_ref().map(|t| t.root.clone());
    }
    s.local.stats_failed = false;
    fill_stats(s);
    s.local.patch = None;
    views::diff::model::clear_cache();
    s.stashes = snap.stashes;
    s.tags = snap.tags;
    s.merge = snap.merge;
    s.local.entries = snap.changes;
    s.changes = s
        .local
        .entries
        .iter()
        .map(|e| ChangedFile {
            path: e.path.clone(),
            status: e.status,
            included: e.staged.is_some() && !e.conflict,
            diff: e
                .staged
                .as_ref()
                .or(e.unstaged.as_ref())
                .cloned()
                .unwrap_or_else(|| FileDiff::new(&e.path, "Unmerged changes")),
        })
        .collect();
    s.account = Account {
        login: if snap.name.is_empty() {
            "Set Git identity".into()
        } else {
            snap.name.clone()
        },
        initials: if snap.name.is_empty() {
            "?".into()
        } else {
            crate::github::initials(&snap.name)
        },
        host: if snap.email.is_empty() {
            "Local Git".into()
        } else {
            snap.email.clone()
        },
    };
    s.settings.git_name = snap.name;
    s.settings.git_email = snap.email;
    if s.route == Route::Settings(SettingsTab::Git) {
        views::settings::sync_edits(s);
    }
    s.history_ui.confirm_revert = None;
    s.changes_ui.menu = None;
    s.changes_ui.confirm_discard = None;
    s.conflicts_ui = Default::default();
    s.diff_ui = Default::default();
    s.tags_ui = Default::default();
    s.stashes_ui = Default::default();
    s.branch_ui = Default::default();
    if changing {
        s.history_ui = Default::default();
    }
    if s.merge.is_some() && (!previous_merge || s.route == Route::Conflicts) {
        s.route = Route::Conflicts;
    } else if s.route == Route::Conflicts {
        s.route = Route::Changes;
    } else if matches!(s.route, Route::Branch(_)) {
        let i = selected
            .filter(|_| !changing)
            .and_then(|name| s.branches.iter().position(|b| b.name == name))
            .unwrap_or(s.current_branch);
        s.route = Route::Branch(i);
    }
}

// Git normally walks up to the next checkout if a nested .git disappears.
// Never retarget an already opened workspace by discovery.
fn reload(root: &Path) -> Result<Snapshot> {
    let snapshot = read::snapshot(root)?;
    if snapshot.target.root != root {
        return Err("Repository moved or removed. Open its new location to continue.".into());
    }
    Ok(snapshot)
}

pub fn refresh(s: &mut State, tx: &mut Tx) {
    if !ready(s, tx) {
        return;
    }
    if let Some(t) = s.local.target.clone() {
        s.local.start("Refreshing…", tx, move || {
            Reply::Refresh(reload(&t.root), None)
        });
    }
}

pub fn dispatch(s: &mut State, action: Action, tx: &mut Tx) {
    if !ready(s, tx) {
        return;
    }
    let Some(t) = s.local.target.clone() else {
        return;
    };
    if s.merge.is_some()
        && !matches!(
            action,
            Action::Resolve(_) | Action::Abort | Action::Continue | Action::Identity(..)
        )
    {
        s.toast("Finish resolving the conflicts first.", true, tx);
        return;
    }
    let label = match action {
        Action::Fetch => "Fetching…",
        Action::Pull => "Pulling…",
        Action::Push | Action::Publish | Action::PushTag(_) => "Pushing…",
        Action::Commit(_) => "Committing…",
        _ => "Updating…",
    };
    s.local.start(label, tx, move || {
        let result = worktree::apply(&t, &action);
        Reply::Refresh(reload(&t.root), Some((action, result)))
    });
}

pub fn confirm(s: &mut State, action: Action, message: String) {
    if !s.local.busy() {
        s.local.confirmation = Some((action, message));
    }
}
pub fn overlays(s: &State, k: &Kit, layer: &mut Vec<El>) {
    if let Some((action, message)) = &s.local.confirmation {
        let tone = if matches!(
            action,
            Action::Stage(_)
                | Action::Unstage(_)
                | Action::Push
                | Action::Publish
                | Action::PushTag(_)
        ) {
            ui::ConfirmTone::Neutral
        } else {
            ui::ConfirmTone::Danger
        };
        ui::confirm_dialog("local/confirm", "Confirm Git operation", "Continue", tone)
            .description(message.clone())
            .on_confirm(|s: &mut State, tx: &mut Tx| {
                if let Some((a, _)) = s.local.confirmation.take() {
                    dispatch(s, a, tx);
                }
            })
            .build(|s| s.local.confirmation = None, k, layer);
    }
}

fn completion(s: &mut State, op: Action, tx: &mut Tx) {
    let text = match op {
        Action::Commit(message) => {
            if message == views::changes::message(s) {
                s.changes_ui.summary.clear();
                s.changes_ui.description.clear();
            }
            "Committed staged changes"
        }
        Action::Identity(..) => "Saved Git identity for this repository",
        Action::Fetch | Action::Pull => {
            s.last_fetched = "just now".into();
            if matches!(op, Action::Fetch) {
                "Fetched remote changes"
            } else {
                "Pulled remote changes"
            }
        }
        Action::Push => "Pushed branch",
        Action::Publish => "Published branch",
        Action::Stash => "Saved stash",
        Action::Ignore(_) => "Added file to .gitignore",
        Action::Discard(_) => "Discarded changes",
        Action::Stage(_) | Action::Unstage(_) => return,
        _ => "Repository updated",
    };
    s.toast(text, false, tx);
}

pub fn poll(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    poll_stats(s, now, tx) | poll_jobs(s, now, tx)
}

/// Copy cached stats onto the loaded commits.
fn fill_stats(s: &mut State) {
    for c in s.commits.iter_mut().filter(|c| c.stats.is_none()) {
        c.stats = s.local.stats.get(&c.sha).cloned();
    }
}

/// While History is open, read the files and line counts its cards show, a batch at a time.
fn poll_stats(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    if let Some((_, _, job)) = &s.local.stats_job {
        if !job.is_finished() {
            tx.wake_at(now + 0.05);
            return false;
        }
        let (root, shas, job) = s.local.stats_job.take().unwrap();
        match job.join() {
            Ok(Ok(mut found)) => {
                // Discard a batch read from a checkout that is no longer open.
                if s.local.stats_root.as_ref() == Some(&root) {
                    for sha in shas {
                        let files = found.remove(&sha).unwrap_or_default();
                        s.local.stats.insert(sha, files);
                    }
                    fill_stats(s);
                }
            }
            _ => s.local.stats_failed = true,
        }
        tx.wake_at(now + 0.03);
        return true;
    }
    if s.route != Route::History || !s.is_local() || s.local.stats_failed {
        return false;
    }
    let Some(root) = s.local.stats_root.clone() else { return false };
    let shas: Vec<String> = s
        .history()
        .into_iter()
        .map(|i| &s.commits[i])
        .filter(|c| c.stats.is_none())
        .take(STATS_BATCH)
        .map(|c| c.sha.clone())
        .collect();
    if shas.is_empty() {
        return false;
    }
    let (path, ids) = (root.clone(), shas.clone());
    s.local.stats_job = Some((root, shas, std::thread::spawn(move || read::stats(&path, &ids))));
    tx.wake_at(now + 0.05);
    false
}

fn poll_jobs(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    if let Some(path) = s.local.startup.take() {
        open(s, Open::Existing(path), tx);
        return true;
    }
    if let Some(job) = s.local.job.as_ref() {
        if !job.is_finished() {
            tx.wake_at(now + 0.03);
            return false;
        }
        let reply = s.local.job.take().unwrap().join();
        s.local.progress = None;
        s.local.opening = false;
        let mut errors = Vec::new();
        match reply {
            Ok(Reply::Open(Ok(snapshot))) => {
                activate(s, &snapshot.target.root);
                replace(s, snapshot);
            }
            Ok(Reply::Open(Err(err))) => errors.push(err),
            Ok(Reply::Refresh(mut snapshot, op)) => {
                if matches!(op, Some((Action::Resolve(_), Ok(()))))
                    && let Ok(new) = &mut snapshot
                    && let (Some(old), Some(merge)) = (&s.merge, &mut new.merge)
                {
                    views::conflicts::retain_choices(old, merge);
                }
                if let Some((Action::Identity(name, email), Ok(()))) = &op
                    && let Ok(snap) = &snapshot
                    && (snap.name != *name || snap.email != *email)
                {
                    errors.push("Your Git configuration overrides the saved identity. Check the effective author in Settings → Git.".to_owned());
                }
                if let Some((op, result)) = op {
                    match result {
                        Err(e) => errors.push(e),
                        Ok(()) if errors.is_empty() => completion(s, op, tx),
                        _ => {}
                    }
                }
                match snapshot {
                    Err(e) => errors.push(format!("Refresh failed. {e}")),
                    Ok(snapshot) => replace(s, snapshot),
                }
            }
            Ok(Reply::Patch(sha, files)) => {
                if let Some((previous, _)) = s.local.patch.take()
                    && let Some(commit) = s.commits.iter_mut().find(|c| c.sha == previous)
                {
                    commit.files.clear();
                }
                views::diff::model::clear_cache();
                s.local.patch = Some((
                    sha.clone(),
                    files.as_ref().map(|_| ()).map_err(Clone::clone),
                ));
                match files {
                    Ok(files) => {
                        if let Some(c) = s.commits.iter_mut().find(|c| c.sha == sha) {
                            c.files = files;
                        }
                    }
                    Err(e) => errors.push(e),
                }
            }
            Err(_) => {
                errors.push("The Git worker stopped unexpectedly. Refresh before retrying.".into())
            }
        }
        if !errors.is_empty() {
            let msg = errors.join(" ");
            s.local.error = Some(msg.clone());
            s.toast(msg, true, tx);
        }
        tx.wake_at(now + 0.03);
        return true;
    }
    if s.route == Route::History
        && let Some(t) = s.local.target.as_ref()
        && let Some(sha) = views::history::open_sha(s)
        && sha != t.head
        && s.local.patch_status(&sha).is_none()
        && s.github.live.is_none()
        && !s.github.busy()
    {
        let path = t.root.clone();
        s.local.start("Loading commit…", tx, move || {
            Reply::Patch(sha.clone(), read::patch(&path, &sha))
        });
        return true;
    }
    false
}
