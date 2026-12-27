//! A real checkout has exactly one outstanding job. Git owns the index and refs.
//! Only complete snapshots replace the repository state shown in the window.
#[cfg(test)]
mod actions_tests;
pub mod auto_fetch;
mod backend;
#[cfg(test)]
mod remote_tests;
#[cfg(test)]
pub(crate) mod tests;

use crate::autowiki::{Store, Wiki};
use crate::remote::Host;
use crate::state::*;
pub use backend::{Backend, Conversation, Location};
use rune::{El, Tx};
#[cfg(test)]
pub use slice_core::{fixture, read};
pub use slice_core::{Action, Entry, Result, Snapshot, Target, actions, worktree};
use std::path::{Path, PathBuf};
use std::thread::JoinHandle;

use crate::{ui, views};
use rune_kit::Kit;
use std::collections::HashMap;
pub use worktree::{Open, expand, safe_clone_url};

const LAST_REPO_FILE: &str = "last_repo.json";

#[derive(Debug, Clone, PartialEq, Eq)]
enum StartupOpen {
    Env(PathBuf),
    Last(Location),
}

/// The repository Slice reopens as it starts.
struct Launch {
    since: f64,
    slow: bool,
}

/// How long a launch stays blank before it says what it is waiting for.
const SLOW_LAUNCH: f64 = 0.4;

#[derive(Default)]
pub struct Workspace {
    pub target: Option<Target>,
    pub entries: Vec<Entry>,
    pub separate: bool,
    pub progress: Option<&'static str>,
    pub confirmation: Option<(Action, String)>,
    pub opening: bool,
    pub error: Option<String>,
    pub paths: HashMap<usize, Location>,
    /// Where `target` lives; set with it when a repository opens.
    location: Option<Location>,
    job: Option<JoinHandle<Reply>>,
    demo: Option<Box<State>>,
    drafts: HashMap<Location, Drafts>,
    patch: Option<(String, Result<()>)>,
    startup: Option<StartupOpen>,
    launch: Option<Launch>,
    /// True when an unreadable or corrupt `repositories.json` could not be moved aside to `.bad`.
    repos_blocked: bool,
    /// Slice's config folder, where each repository's wiki is saved. `None` (no home folder, and app tests that
    /// don't pass one) keeps wikis in memory.
    pub config: Option<PathBuf>,
    /// The places for AI jobs Slice starts by itself.
    pub slots: crate::slots::Slots,
    /// Per-commit file stats for History cards, by SHA, for the checkout at `stats_root`.
    /// A commit's files never change, so refreshes keep them and read only new commits.
    stats: HashMap<String, Vec<FileStat>>,
    stats_root: Option<Location>,
    /// The batch being read: checkout, requested SHAs, worker. Separate from `job` so it
    /// never makes the workspace busy or blocks a Git operation.
    stats_job: Option<StatsJob>,
    /// A batch failed: stop reading until the next refresh (cards just omit their stats).
    stats_failed: bool,
    /// Opt-in background fetch state and worker. Never blocks manual Git actions.
    pub auto_fetch: auto_fetch::AutoFetch,
    /// Foreground jobs started so far; a background fetch overtaken by one discards its read.
    runs: u64,
}

type StatsJob = (Location, Vec<String>, JoinHandle<Result<HashMap<String, Vec<FileStat>>>>);

/// Commits whose stats one worker run reads.
const STATS_BATCH: usize = 100;

struct Drafts {
    summary: String,
    description: String,
    wiki: Wiki,
    wiki_ui: views::autowiki::AutoWikiUi,
}

enum Reply {
    Open(Result<(Location, Snapshot)>, Option<(String, Result<()>)>),
    Refresh(Result<Snapshot>, Option<(Action, Result<()>)>, Option<(String, Result<()>)>),
    Patch(String, Result<Vec<FileDiff>>),
}

fn join_bg_fetch(
    prev: Option<(String, JoinHandle<auto_fetch::BgReply>)>,
) -> Option<(String, Result<()>)> {
    prev.map(|(remote, handle)| {
        let outcome = match handle.join() {
            Ok(auto_fetch::BgReply::Ok(_)) => Ok(()),
            Ok(auto_fetch::BgReply::Err(err)) => Err(err),
            Err(_) => Err("Background fetch stopped.".into()),
        };
        (remote, outcome)
    })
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

    pub fn stats_cached_count(&self) -> usize {
        self.stats.len()
    }

    pub fn stats_in_flight(&self) -> Option<usize> {
        self.stats_job.as_ref().map(|(_, shas, _)| shas.len())
    }

    pub fn loaded_patch_sha(&self) -> Option<&str> {
        self.patch.as_ref().map(|(sha, _)| sha.as_str())
    }

    /// The wikis of the repositories switched away from, with their open editors.
    pub fn parked_wikis(&mut self) -> impl Iterator<Item = (&mut Wiki, &mut views::autowiki::AutoWikiUi)> {
        self.drafts.values_mut().map(|d| (&mut d.wiki, &mut d.wiki_ui))
    }

    pub fn location(&self) -> Option<&Location> {
        self.location.as_ref()
    }

    /// The open repository's host and path, when it is a remote repository.
    pub fn remote(&self) -> Option<(&Host, &Path)> {
        match self.location.as_ref()? {
            Location::Remote { host, path } => Some((host, path)),
            Location::Local(_) => None,
        }
    }

    /// Puts a view test in the state an open would leave, without reading a repository.
    #[cfg(test)]
    pub fn set_location(&mut self, location: Option<Location>) {
        self.location = location;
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
        // Every app test builds its State here, so its Git never reads the developer's config.
        #[cfg(test)]
        fixture::isolate_git();
        let mut this = Self { config: crate::theme::store::config_dir(), ..Self::default() };
        if let Some(dir) = this.config.clone() {
            this.separate =
                std::fs::read_to_string(dir.join("staging")).is_ok_and(|v| v.trim() == "separate");
            let (locations, blocked) = load_repositories(&dir.join("repositories.json"));
            this.repos_blocked = blocked;
            for location in locations {
                this.register(repos, &location);
            }
            this.startup = std::env::var_os("SLICE_OPEN_REPO")
                .filter(|v| !v.is_empty())
                .map(|v| StartupOpen::Env(PathBuf::from(v)));
        }
        this
    }

    /// Queues the last opened repository to reopen on startup, when `SLICE_OPEN_REPO` was not
    /// given and the saved location is still usable.
    pub fn queue_last_repo(&mut self) {
        if self.startup.is_some() {
            return;
        }
        let Some(dir) = self.config.as_deref() else {
            return;
        };
        let Some(location) = load_last_repo(&dir.join(LAST_REPO_FILE)) else {
            return;
        };
        if let Location::Local(path) = &location
            && !path.exists()
        {
            return;
        }
        self.opening = true;
        self.startup = Some(StartupOpen::Last(location));
    }

    /// Slice is starting straight into a repository, so Welcome must not show yet. `Some(true)`
    /// once that takes long enough to say so.
    pub fn launching(&self) -> Option<bool> {
        match &self.launch {
            Some(launch) => Some(launch.slow),
            None => self.startup.is_some().then_some(false),
        }
    }

    fn register(&mut self, repos: &mut Vec<Repo>, location: &Location) -> usize {
        if let Some((&i, _)) = self.paths.iter().find(|(_, l)| *l == location) {
            return i;
        }
        let i = repos.len();
        let (owner, host) = match location {
            Location::Local(_) => ("Local repository", "local"),
            Location::Remote { host, .. } => ("Remote repository", host.as_str()),
        };
        repos.push(Repo {
            name: location
                .path()
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            owner: owner.into(),
            host: host.into(),
        });
        self.paths.insert(i, location.clone());
        i
    }

    pub fn set_separate(&mut self, separate: bool) {
        self.separate = separate;
        if let Some(dir) = self.config.clone().or_else(crate::theme::store::config_dir) {
            let path = dir.join("staging");
            let value = if separate { "separate" } else { "checkboxes" };
            if let Err(e) = crate::private_file::write(&path, value.as_bytes()) {
                eprintln!("Could not save staging preference to {}: {e}", path.display());
            }
        }
    }

    fn knows(&self, location: &Location) -> bool {
        self.paths.values().any(|l| l == location)
    }

    fn start(
        &mut self,
        label: &'static str,
        tx: &mut Tx,
        job: impl FnOnce() -> Reply + Send + 'static,
    ) {
        self.runs += 1;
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
    let existing = match &source {
        Open::Existing(path) => Some(Location::Local(path.clone())),
        _ => None,
    };
    let known = existing.as_ref().is_some_and(|loc| s.local.knows(loc));
    if !ready(s, tx) {
        return;
    }
    let prev_bg_fetch = existing
        .as_ref()
        .and_then(|loc| s.local.auto_fetch.take_in_flight(loc));
    start_open(s, tx, move || {
        let fetched = join_bg_fetch(prev_bg_fetch);
        (
            source
                .prepare()
                .and_then(|root| load(Location::Local(root), known)),
            fetched,
        )
    });
}

/// Opens `source` on `host`. Clone and Create run there (the host validates the URL, refuses an
/// existing destination and makes the first commit), then the new folder loads like any other.
pub fn open_remote(s: &mut State, host: Host, source: Open, tx: &mut Tx) {
    let Open::Existing(path) = source else {
        let on_host = Location::Remote { host, path: PathBuf::new() };
        return start_open(s, tx, move || {
            let backend = on_host.backend();
            let result = backend
                .connect()
                .and_then(|()| load(on_host.at(backend.prepare(source)?), false));
            (result, None)
        });
    };
    let location = Location::Remote { host, path };
    let known = s.local.knows(&location);
    if !ready(s, tx) {
        return;
    }
    let prev_bg_fetch = s.local.auto_fetch.take_in_flight(&location);
    start_open(s, tx, move || {
        let fetched = join_bg_fetch(prev_bg_fetch);
        (load(location, known), fetched)
    });
}

fn start_open(
    s: &mut State,
    tx: &mut Tx,
    job: impl FnOnce() -> (Result<(Location, Snapshot)>, Option<(String, Result<()>)>) + Send + 'static,
) {
    if !ready(s, tx) {
        return;
    }
    s.local.opening = true;
    s.local.start("Opening repository…", tx, move || {
        let (result, fetched) = job();
        Reply::Open(result, fetched)
    });
}

/// Read the repository at `location`, which becomes its toplevel. A remembered location
/// must still be one (see [`reload`]).
fn load(location: Location, known: bool) -> Result<(Location, Snapshot)> {
    let backend = location.backend();
    backend.connect()?;
    let snapshot = if known {
        reload(&backend, location.path())?
    } else {
        backend.snapshot(location.path())?
    };
    Ok((location.at(snapshot.target.root.clone()), snapshot))
}

pub fn select(s: &mut State, i: usize, tx: &mut Tx) {
    if i >= s.repos.len() || !ready(s, tx) {
        return;
    }
    if let Some(location) = s.local.paths.get(&i).cloned() {
        let prev_bg_fetch = s.local.auto_fetch.take_in_flight(&location);
        start_open(s, tx, move || {
            let fetched = join_bg_fetch(prev_bg_fetch);
            (load(location, true), fetched)
        });
    } else {
        let unsafe_draft = save_draft(s);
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
            let remotes = std::mem::take(&mut s.remotes);
            let merge_apps = std::mem::take(&mut s.merge_apps);
            let api_apps = std::mem::take(&mut s.api_apps);
            let connectors = take_connectors(s);
            let profiler_ui = std::mem::take(&mut s.profiler_ui);
            let diff_mode = s.diff_mode;
            let sidebar_visible = s.sidebar_visible;
            *s = *demo;
            s.remotes = remotes;
            s.accounts = accounts;
            s.merge_apps = merge_apps;
            s.api_apps = api_apps;
            s.connectors = connectors;
            s.profiler_ui = profiler_ui;
            s.settings = settings;
            s.diff_mode = diff_mode;
            s.sidebar_visible = sidebar_visible;
            s.repos = repos;
            local.target = None;
            local.location = None;
            local.entries.clear();
            local.error = None;
            local.runs += 1;
            local.auto_fetch.reset();
            s.local = local;
        }
        s.active_repo = i;
        s.route = Route::Changes;
        s.toast(
            format!("Switched to demo · {}", s.repo().full_name()),
            false,
            tx,
        );
        if let Some(warning) = unsafe_draft {
            s.toast(warning, true, tx);
        }
    }
}

/// The connectors belong to this Slice, not the repository. A send is about the repository being
/// left, so it stays behind.
fn take_connectors(s: &mut State) -> crate::connectors::Connectors {
    let mut connectors = std::mem::take(&mut s.connectors);
    connectors.send = None;
    connectors
}

/// Keeps what was typed in the open repository for when it is opened again. `Some` when the wiki edit is only in
/// memory: what to tell the user, after the switch.
fn save_draft(s: &mut State) -> Option<String> {
    let mut warning = None;
    if let Some(location) = s.local.location.clone() {
        views::autowiki::drafts::flush(s);
        if let Some(why) = s.autowiki_ui.editor.as_ref().and_then(|e| e.autosave.error()) {
            warning = Some(format!(
                "Slice can't keep a draft of your AutoWiki edit in {}: {why}. Save it there before you close Slice.",
                s.repo().name
            ));
        }
        let nothing = Wiki::in_memory(Vec::new());
        s.local.drafts.insert(
            location,
            Drafts {
                summary: s.changes_ui.summary.text.clone(),
                description: s.changes_ui.description.text.clone(),
                wiki: std::mem::replace(&mut s.autowiki, nothing),
                wiki_ui: std::mem::take(&mut s.autowiki_ui),
            },
        );
    }
    warning
}

fn activate(s: &mut State, location: Location, tx: &mut Tx) {
    let unsafe_draft = save_draft(s);
    let mut local = std::mem::take(&mut s.local);
    let mut fresh = State::new_boxed();
    fresh.accounts = std::mem::take(&mut s.accounts);
    // The merge Apps & API Bot Apps belong to this Slice, not the repository.
    fresh.merge_apps = std::mem::take(&mut s.merge_apps);
    fresh.api_apps = std::mem::take(&mut s.api_apps);
    fresh.connectors = take_connectors(s);
    fresh.profiler_ui = std::mem::take(&mut s.profiler_ui);
    fresh.settings = s.settings.clone();
    fresh.remotes = std::mem::take(&mut s.remotes);
    fresh.diff_mode = s.diff_mode;
    fresh.sidebar_visible = s.sidebar_visible;
    fresh.repos = s.repos.clone();
    fresh.active_repo = local.register(&mut fresh.repos, &location);
    fresh.pull_requests.clear();
    fresh.last_fetched = "".into();
    // The Connected inbox runs Git and gh on this machine, so only a local checkout gets a path.
    if let Location::Local(root) = &location {
        fresh.github.path = rune::TextEdit::new(root.to_string_lossy());
    }
    if let Some(draft) = local.drafts.remove(&location) {
        fresh.changes_ui.summary = rune::TextEdit::new(&draft.summary);
        fresh.changes_ui.description = rune::TextEdit::new(&draft.description);
        fresh.autowiki = draft.wiki;
        fresh.autowiki_ui = draft.wiki_ui;
        // Another window may have saved pages meanwhile.
        fresh.autowiki.reload();
    } else {
        fresh.autowiki = Wiki::open(local.config.as_deref().map(|config| Store::new(config, &location)));
    }
    let repo_slug = crate::api_bot::github_repo(&fresh).unwrap_or_default();
    fresh.api_bot = crate::api_bot::ApiBot::open(
        local
            .config
            .as_deref()
            .map(|config| crate::api_bot::store::Store::new(config, &location)),
        repo_slug,
    );
    fresh.api_bot.load_github_manifests();
    views::autowiki::drafts::resume(&mut fresh);
    let mut save_error = None;
    if let Some(dir) = crate::theme::store::config_dir() {
        let repos_path = dir.join("repositories.json");
        if local.repos_blocked
            && matches!(
                std::fs::symlink_metadata(&repos_path),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound
            )
        {
            local.repos_blocked = false;
        }
        if local.repos_blocked {
            save_error = Some(
                "Slice couldn't read repositories.json on startup, so the repository list wasn't saved. Fix or move repositories.json to resume saving."
                    .into(),
            );
        } else if let Ok(data) = backend::repositories_json(
            (0..fresh.repos.len()).filter_map(|i| local.paths.get(&i)),
        ) && let Err(e) = crate::private_file::write(&repos_path, &data)
        {
            save_error = Some(format!("Slice couldn't save the repository list. {e}"));
        }
    }
    if let Some(dir) = local.config.as_deref() {
        save_last_repo(&dir.join(LAST_REPO_FILE), &location);
    }
    local.location = Some(location);
    local.auto_fetch.reset();
    std::mem::swap(s, &mut fresh);
    if local.demo.is_none() {
        fresh.add_repo_ui = Default::default();
        fresh.sidebar_ui.repo_picker.close();
        local.demo = Some(fresh);
    }
    s.local = local;
    if let Some(warning) = unsafe_draft {
        s.toast(warning, true, tx);
    }
    if let Some(warning) = save_error {
        s.toast(warning, true, tx);
    }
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
    let prev_remote = s.local.target.as_ref().and_then(|t| t.remote.clone());
    s.local.confirmation = None;
    let next_remote = snap.target.remote.clone();
    s.local.target = Some(snap.target);
    if prev_remote != next_remote {
        s.local.auto_fetch.reset();
    }
    s.branches = snap.branches;
    s.current_branch = snap.current;
    s.commits = snap.commits;
    if s.local.stats_root != s.local.location {
        s.local.stats.clear();
        s.local.stats_root = s.local.location.clone();
    }
    s.local.stats_failed = false;
    fill_stats(s);
    s.local.patch = None;
    views::diff::model::clear_cache_with_reason("local::replace (snapshot)");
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

/// `git fetch --no-prune-tags` only adds new tags and never moves, edits or deletes existing
/// local tags. Reject background target adoption if any prior local tag changed outside Slice.
fn tags_only_added(old: &[Tag], new: &[Tag]) -> bool {
    old.iter().all(|prev| {
        !prev.oid.is_empty()
            && new.iter().any(|cur| {
                cur.name == prev.name
                    && cur.oid == prev.oid
                    && cur.sha == prev.sha
                    && cur.message == prev.message
                    && cur.tagger == prev.tagger
            })
    })
}

/// Applies a background fetch's snapshot without disturbing open dialogs, menus, expanded
/// diffs, or unsaved form text. Only updates `local.target` when the cryptographic digest of
/// all non-fetch state (`local_stamp`) is unchanged and no existing local tag changed, so
/// Slice's external-edit guard stays intact even for binary files, oversized patches and tags.
pub(super) fn replace_quiet(s: &mut State, snap: Snapshot) {
    let same_head = s.local.target.as_ref().is_some_and(|t| {
        t.head == snap.target.head
            && t.branch == snap.target.branch
            && t.detached == snap.target.detached
    }) && s.merge.is_none()
        && snap.merge.is_none();
    if !same_head {
        return;
    }
    let same_local = s
        .local
        .target
        .as_ref()
        .is_some_and(|t| t.same_local_state(&snap.target))
        && tags_only_added(&s.tags, &snap.tags);
    let selected = if let Route::Branch(i) = s.route {
        s.branches.get(i).map(|b| b.name.clone())
    } else {
        None
    };
    let loaded_patch = s.local.patch.as_ref().and_then(|(sha, _)| {
        s.commits
            .iter()
            .find(|c| &c.sha == sha && !c.files.is_empty())
            .map(|c| (sha.clone(), c.files.clone()))
    });
    if same_local {
        s.local.target = Some(snap.target);
        s.stashes = snap.stashes;
        s.tags = snap.tags;
    }
    s.branches = snap.branches;
    s.current_branch = snap.current;
    s.commits = snap.commits;
    if let Some((sha, files)) = loaded_patch
        && let Some(c) = s.commits.iter_mut().find(|c| c.sha == sha)
    {
        c.files = files;
    }
    fill_stats(s);
    if matches!(s.route, Route::Branch(_)) {
        let i = selected
            .and_then(|name| s.branches.iter().position(|b| b.name == name))
            .unwrap_or(s.current_branch);
        s.route = Route::Branch(i);
    }
}

// Git normally walks up to the next checkout if a nested .git disappears.
// Never retarget an already opened workspace by discovery.
fn reload(backend: &Backend, root: &Path) -> Result<Snapshot> {
    let snapshot = backend.snapshot(root)?;
    if snapshot.target.root != root {
        return Err("Repository moved or removed. Open its new location to continue.".into());
    }
    Ok(snapshot)
}

pub fn refresh(s: &mut State, tx: &mut Tx) {
    if !ready(s, tx) {
        return;
    }
    if let Some(location) = s.local.location.clone() {
        crate::accounts::recheck_host(s, tx);
        let prev_bg_fetch = s.local.auto_fetch.take_in_flight(&location);
        s.local.start("Refreshing…", tx, move || {
            let fetched = join_bg_fetch(prev_bg_fetch);
            let backend = location.backend();
            Reply::Refresh(
                backend.connect().and_then(|()| reload(&backend, location.path())),
                None,
                fetched,
            )
        });
    }
}

pub fn dispatch(s: &mut State, action: Action, tx: &mut Tx) {
    if !ready(s, tx) {
        return;
    }
    let (Some(t), Some(location)) = (s.local.target.clone(), s.local.location.clone()) else {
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
    // Wait for any in-flight background fetch before running a foreground Git action so
    // the two never race on `.git` locks or invalidate `Target.stamp` underneath the user.
    let prev_bg_fetch = s.local.auto_fetch.take_in_flight(&location);
    let expected_tags = prev_bg_fetch.as_ref().map(|_| s.tags.clone());
    let expected_merge = s.merge.is_some();
    let allow_ref_advance = match &action {
        Action::Push | Action::Publish => false,
        Action::Merge(name) if name.starts_with(actions::REMOTE_PREFIX) => false,
        _ => true,
    };
    s.local.start(label, tx, move || {
        let mut target = t;
        let fetched = prev_bg_fetch.map(|(remote, prev)| {
            let outcome = match prev.join() {
                Ok(auto_fetch::BgReply::Ok(bg_snap)) => {
                    if allow_ref_advance
                        && bg_snap.target.same_local_state(&target)
                        && bg_snap.merge.is_some() == expected_merge
                        && expected_tags
                            .as_deref()
                            .is_some_and(|old| tags_only_added(old, &bg_snap.tags))
                    {
                        // Only remote-tracking refs or new tags moved during the background fetch; adopt its fresh stamp.
                        target = bg_snap.target;
                    }
                    Ok(())
                }
                Ok(auto_fetch::BgReply::Err(err)) => Err(err),
                Err(_) => Err("Background fetch stopped.".into()),
            };
            (remote, outcome)
        });
        let backend = location.backend();
        let result = backend.apply(&target, &action);
        Reply::Refresh(reload(&backend, location.path()), Some((action, result)), fetched)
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
    poll_stats(s, now, tx) | poll_jobs(s, now, tx) | auto_fetch::poll(s, now, tx)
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
        let batch_len = shas.len();
        match job.join() {
            Ok(Ok(mut found)) => {
                // Discard a batch read from a checkout that is no longer open.
                if s.local.stats_root.as_ref() == Some(&root) {
                    let loaded = found.len();
                    for sha in shas {
                        let files = found.remove(&sha).unwrap_or_default();
                        s.local.stats.insert(sha, files);
                    }
                    fill_stats(s);
                    crate::profiler::event(
                        crate::profiler::FlowCategory::Worker,
                        "local::stats_ready",
                        format!("{loaded}/{batch_len} commits (total cached={})", s.local.stats.len()),
                    );
                }
            }
            _ => {
                s.local.stats_failed = true;
                crate::profiler::event(
                    crate::profiler::FlowCategory::Worker,
                    "local::stats_failed",
                    format!("batch {batch_len} commits"),
                );
            }
        }
        tx.wake_at(now + 0.03);
        return true;
    }
    if s.route != Route::History || !s.is_local() || s.local.stats_failed {
        return false;
    }
    let Some(location) = s.local.stats_root.clone() else { return false };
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
    let (backend, ids) = (location.backend(), shas.clone());
    let path = location.path().to_owned();
    crate::profiler::event(
        crate::profiler::FlowCategory::Worker,
        "local::spawn_stats",
        format!("batch {} commits", shas.len()),
    );
    s.local.stats_job = Some((location, shas, std::thread::spawn(move || backend.stats(&path, &ids))));
    tx.wake_at(now + 0.05);
    false
}

fn poll_jobs(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    if let Some(startup) = s.local.startup.take() {
        match startup {
            StartupOpen::Env(path) => open(s, Open::Existing(path), tx),
            StartupOpen::Last(location) => {
                let known = s.local.knows(&location);
                start_open(s, tx, move || (load(location, known), None));
            }
        }
        s.local.launch = s.local.job.is_some().then_some(Launch { since: now, slow: false });
        return true;
    }
    if let Some(job) = s.local.job.as_ref() {
        if !job.is_finished() {
            tx.wake_at(now + 0.03);
            return match &mut s.local.launch {
                Some(launch) if !launch.slow && now - launch.since >= SLOW_LAUNCH => {
                    launch.slow = true;
                    true
                }
                _ => false,
            };
        }
        let reply = s.local.job.take().unwrap().join();
        s.local.progress = None;
        s.local.opening = false;
        s.local.launch = None;
        let mut errors = Vec::new();
        match reply {
            Ok(Reply::Open(Ok((location, snapshot)), fetched)) => {
                activate(s, location, tx);
                replace(s, snapshot);
                let active_remote = s.local.target.as_ref().and_then(|t| t.remote.as_deref());
                match fetched {
                    Some((remote, Ok(()))) if active_remote == Some(remote.as_str()) => {
                        auto_fetch::record_manual_ok(s, now);
                    }
                    Some((remote, Err(err))) if active_remote == Some(remote.as_str()) => {
                        auto_fetch::record_manual_err(s, now, &err);
                    }
                    _ => {}
                }
            }
            Ok(Reply::Open(Err(err), _)) => errors.push(err),
            Ok(Reply::Refresh(mut snapshot, op, fetched)) => {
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
                let manual_remote = s.local.target.as_ref().and_then(|t| t.remote.clone());
                let manual_fetch_op = matches!(op, Some((Action::Fetch | Action::Pull, _)));
                let manual_fetch_only = matches!(op, Some((Action::Fetch, _)));
                if let Some((op, result)) = op {
                    match result {
                        Err(e) => errors.push(e),
                        Ok(()) if errors.is_empty() => completion(s, op, tx),
                        _ => {}
                    }
                }
                let snapshot_ok = snapshot.is_ok();
                match snapshot {
                    // A lost connection fails the action and the refresh alike: say it once.
                    Err(e) if errors.contains(&e) => {}
                    Err(e) => errors.push(format!("Refresh failed. {e}")),
                    Ok(snapshot) => replace(s, snapshot),
                }
                let active_remote = s.local.target.as_ref().and_then(|t| t.remote.as_deref());
                if manual_fetch_op && errors.is_empty() {
                    if active_remote.is_some() && active_remote == manual_remote.as_deref() {
                        auto_fetch::record_manual_ok(s, now);
                    }
                } else if manual_fetch_only && let Some(err) = errors.first() {
                    if active_remote.is_some() && active_remote == manual_remote.as_deref() {
                        auto_fetch::record_manual_err(s, now, err);
                    }
                } else if !manual_fetch_op {
                    match fetched {
                        Some((remote, Ok(())))
                            if snapshot_ok && active_remote == Some(remote.as_str()) =>
                        {
                            auto_fetch::record_manual_ok(s, now);
                        }
                        Some((remote, Ok(()))) if active_remote == Some(remote.as_str()) => {
                            auto_fetch::defer_next(s, now);
                        }
                        Some((remote, Err(err))) if active_remote == Some(remote.as_str()) => {
                            auto_fetch::record_manual_err(s, now, &err);
                        }
                        _ => {}
                    }
                }
            }
            Ok(Reply::Patch(sha, files)) => {
                if let Some((previous, _)) = s.local.patch.take()
                    && let Some(commit) = s.commits.iter_mut().find(|c| c.sha == previous)
                {
                    commit.files.clear();
                }
                let short = &sha[..7.min(sha.len())];
                views::diff::model::clear_cache_with_reason(&format!("Reply::Patch ({short})"));
                s.local.patch = Some((
                    sha.clone(),
                    files.as_ref().map(|_| ()).map_err(Clone::clone),
                ));
                match files {
                    Ok(files) => {
                        if crate::profiler::is_recording() {
                            let (n, bytes, lines) = crate::profiler::files_summary(&files);
                            crate::profiler::event(
                                crate::profiler::FlowCategory::Worker,
                                "local::patch_applied",
                                format!("{short} · {n} files · {} · {lines} lines", crate::profiler::fmt_bytes(bytes)),
                            );
                        }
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
        && let Some(location) = s.local.location.clone()
        && let Some(sha) = views::history::open_sha(s)
        && sha != t.head
        && s.local.patch_status(&sha).is_none()
        && s.github.live.is_none()
        && !s.github.busy()
    {
        let path = t.root.clone();
        let short = &sha[..7.min(sha.len())];
        crate::profiler::event(
            crate::profiler::FlowCategory::Worker,
            "local::spawn_patch",
            format!("sha={short}"),
        );
        s.local.start("Loading commit…", tx, move || {
            Reply::Patch(sha.clone(), location.backend().patch(&path, &sha))
        });
        return true;
    }
    false
}

/// Reads `repositories.json`. Missing returns empty and unblocked; corrupt JSON is moved aside
/// to `repositories.json.bad` (blocking saves if the rename fails); any other I/O error leaves
/// the file untouched and blocks future saves so saved repositories are never overwritten.
fn load_repositories(path: &Path) -> (Vec<Location>, bool) {
    match std::fs::read(path) {
        Ok(bytes) => match backend::parse_repositories_strict(&bytes) {
            Ok(locations) => (locations, false),
            Err(_) => {
                let blocked = std::fs::rename(path, path.with_extension("json.bad")).is_err();
                (Vec::new(), blocked)
            }
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (Vec::new(), false),
        Err(_) => (Vec::new(), true),
    }
}

fn load_last_repo(path: &Path) -> Option<Location> {
    let bytes = std::fs::read(path).ok()?;
    backend::parse_location(&bytes)
}

fn save_last_repo(path: &Path, location: &Location) {
    match backend::location_json(location)
        .map_err(std::io::Error::other)
        .and_then(|bytes| crate::private_file::write(path, &bytes))
    {
        Ok(()) => {}
        Err(e) => eprintln!("Could not save last repository to {}: {e}", path.display()),
    }
}

/// Forgets the last opened repository (called on Sign out).
pub fn clear_last_repo(local: &mut Workspace) {
    local.startup = None;
    if let Some(dir) = local.config.as_deref() {
        let path = dir.join(LAST_REPO_FILE);
        if let Err(e) = std::fs::remove_file(&path)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            eprintln!("Could not clear last repository at {}: {e}", path.display());
        }
    }
}
