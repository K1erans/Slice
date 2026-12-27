//! The whole app state: one plain struct, mutated by handlers
//! (`.on_press(|s: &mut State, tx: &mut Tx| ..)`) between frames.
//!
//! Demo actions update sample data. Local workspaces receive Git snapshots.
//!
//! Each area of the window owns a `*Ui` struct for its view-local state
//! (selection, open menus, text inputs) defined in its own `views/*.rs` file and
//! embedded below. Add fields to YOUR area's struct, not to `State`.
//!
//! Fake latency: call `s.run_op(op, secs, tx)`; `poll` completes it when due.

use rune::Tx;

use crate::views;

// ---------------------------------------------------------------------------
// Navigation

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Route {
    /// Working-tree changes + commit box.              Ctrl+1
    Changes,
    /// Commit history of the current branch.            Ctrl+2
    History,
    /// Overview of one branch (index into `branches`).
    Branch(usize),
    /// Pull request inbox.                              Ctrl+3 / Ctrl+4
    PullRequests(PrFilter),
    /// Repository-wide merge queue in the demo workspace.
    AutoMerge,
    /// The connected repository's automations: rules and run log.
    Automations,
    /// Guided review of `State::review` (a PR or local changes).   Ctrl+R
    Review,
    /// Stashed changes.
    Stashes,
    /// Tags of the repository.
    Tags,
    /// The repository's AutoWiki (`State::autowiki`).
    AutoWiki,
    /// API Bot (placeholder page for now).
    ApiBot,
    /// Merge in progress with conflicted files (`State::merge`).
    Conflicts,
    /// Settings, on one tab.                            Ctrl+,
    Settings(SettingsTab),
    /// Sign in or continue locally, then pick a repository.
    Welcome,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsTab {
    Account,
    Git,
    Remotes,
    GuidedReview,
    Connectors,
    ServerApps,
    Appearance,
    Shortcuts,
    #[cfg(any(target_os = "macos", all(test, unix)))]
    Updates,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrFilter {
    All,
    WaitingOnYou,
    Yours,
    Pending,
}

impl PrFilter {
    pub const TABS: [Self; 4] = [Self::All, Self::WaitingOnYou, Self::Yours, Self::Pending];
    pub fn label(self) -> &'static str {
        match self {
            Self::All => "Pull requests",
            Self::WaitingOnYou => "Review requests",
            Self::Yours => "My pull requests",
            Self::Pending => "Pending reviews",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DiffMode {
    Unified,
    Split,
}

// ---------------------------------------------------------------------------
// Domain (mock)

pub use slice_core::{
    Branch, Commit, ConflictFile, ConflictHunk, FileDiff, FileStat, FileStatus, MergeInProgress,
    Resolution, Stash, Tag,
};

/// Whole-file context for a diff. It needs the diff view's model, so it lives in the app
/// rather than next to [`FileDiff`] in the Git layer.
pub trait FileDiffExt: Sized {
    /// The same diff with its whole file known: `around` is the unchanged code before
    /// the first hunk, between each pair of hunks, and after the last (`hunks + 1`
    /// pieces, each a run of whole lines, `""` for none). The hunks' own lines are
    /// woven in, so the file always agrees with the diff.
    fn around(self, around: &[&str]) -> Self;
    /// The whole file before the change, when [`FileDiff::head`] is known.
    fn base(&self) -> Option<String>;
}

impl FileDiffExt for FileDiff {
    fn around(mut self, around: &[&str]) -> Self {
        self.head = Some(crate::views::diff::model::assemble_head(&self.unified, around).into());
        self
    }

    fn base(&self) -> Option<String> {
        crate::views::diff::model::base_of(self)
    }
}

#[derive(Clone, Debug)]
pub struct Repo {
    pub owner: String,
    pub name: String,
    pub host: String,
}

impl Repo {
    pub fn full_name(&self) -> String {
        format!("{}/{}", self.owner, self.name)
    }
    pub fn initial(&self) -> String {
        self.name.chars().next().unwrap_or('?').to_uppercase().to_string()
    }
}

#[derive(Clone, Debug)]
pub struct ChangedFile {
    pub path: String,
    pub status: FileStatus,
    /// Included in the next commit (checkbox).
    pub included: bool,
    pub diff: FileDiff,
}

/// Mock data does not produce every state yet; the views handle all of them.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrState {
    Open,
    Draft,
    Merged,
    Closed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChecksState {
    Passing,
    Failing,
    Pending,
    /// No checks reported, or GitHub can't report them. Never shown as a pass.
    Unavailable,
}

/// One check (CheckRun or StatusContext) on the PR's head commit. `state` is never Unavailable.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Check {
    pub name: String,
    pub state: ChecksState,
    pub required: bool,
    /// Its log: an `https://` URL GitHub returned, or none.
    pub url: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReviewDecision {
    Approved,
    ChangesRequested,
    ReviewRequired,
}

/// GitHub's mergeStateStatus, with HAS_HOOKS folded into Clean and mergeable=CONFLICTING into Dirty.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MergeStatus {
    Clean,
    Unstable,
    Blocked,
    Behind,
    Dirty,
    Draft,
    Unknown,
}

/// What GitHub says about merging a live PR.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Readiness {
    /// Detail only; Dirty or Unknown in the list.
    pub status: MergeStatus,
    /// None: the repository requires no review.
    pub decision: Option<ReviewDecision>,
    /// Latest approving reviewers. Detail only; empty in the list.
    pub approved_by: Vec<String>,
    /// Latest reviewers requesting changes. Detail only; empty in the list.
    pub changes_by: Vec<String>,
}

/// An inline discussion on a file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Thread {
    /// GraphQL node id, used to resolve, reopen and reply.
    pub id: String,
    pub path: String,
    /// Current line on the PR head; None when the line is gone.
    pub line: Option<u32>,
    pub original_line: Option<u32>,
    pub resolved: bool,
    pub outdated: bool,
    /// The first comment's diff hunk, as GitHub returns it.
    pub hunk: String,
    /// Oldest first, `location` None.
    pub comments: Vec<PrComment>,
}

/// A submitted review's verdict, shown as a tag on its timeline entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Approved,
    ChangesRequested,
    Dismissed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrComment {
    pub author: String,
    pub author_initials: String,
    /// Display text: "40 min ago".
    pub age: String,
    /// When it was written, ISO 8601 as GitHub sends it; orders a live timeline. Empty in the demo.
    pub at: String,
    /// The review verdict this timeline entry carries, if it is a review.
    pub verdict: Option<Verdict>,
    pub body: String,
    /// (path, line) for inline review comments.
    pub location: Option<(String, u32)>,
    /// Written by a bot: GitHub author type Bot, or a login ending in `[bot]`.
    pub bot: bool,
}

#[derive(Clone, Debug)]
pub struct PullRequest {
    pub number: u32,
    pub title: String,
    pub body: String,
    pub author: String,
    pub author_initials: String,
    pub head: String,
    pub base: String,
    pub state: PrState,
    pub checks: ChecksState,
    pub age: String,
    pub additions: usize,
    pub deletions: usize,
    /// Your review is requested.
    pub review_requested: bool,
    /// The head commit (headRefOid). Empty for demo PRs.
    pub head_sha: String,
    /// Label names, as GitHub returns them.
    pub labels: Vec<String>,
    /// Opened by you.
    pub mine: bool,
    pub unread: bool,
    pub comments: Vec<PrComment>,
    pub files: Vec<FileDiff>,
    /// Opened from a fork (isCrossRepository); `head` is then "owner:branch".
    pub fork: bool,
    /// The head branch name alone (headRefName).
    pub head_ref: String,
    /// Each check on the head commit. Detail only; empty in the list.
    pub check_runs: Vec<Check>,
    /// None for demo PRs.
    pub readiness: Option<Readiness>,
    /// Review threads. Detail only; empty in the list and the demo.
    pub threads: Vec<Thread>,
}

#[derive(Clone, Debug)]
pub struct Account {
    pub login: String,
    pub initials: String,
    pub host: String,
}

/// User preferences (Settings page).
#[derive(Clone, Debug)]
pub struct Settings {
    pub layout: Layout,
    pub review_layout: ReviewLayout,
    pub compact_files: bool,
    pub git_name: String,
    pub git_email: String,
    pub default_branch: String,
    /// Clone location.
    pub clone_dir: String,
    /// The hosts added as remotes, in order.
    pub remotes: Vec<crate::remote::Host>,
    /// Fetch in the background every few minutes.
    pub auto_fetch: bool,
    /// Confirm before discarding changes.
    pub confirm_discard: bool,
    pub confirm_force_push: bool,
    /// Text size, in points, of diffs.
    pub diff_font_size: u32,
    pub show_whitespace: bool,
    pub guide: crate::guide::GuideSettings,
    /// The chosen theme: a built-in preset's id or a custom theme's.
    pub theme_id: String,
    /// Themes the user made (Settings → Appearance), saved by `theme::store`.
    pub custom_themes: Vec<crate::theme::Theme>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Layout {
    #[default]
    Sidebar,
    Rail,
    Tabs,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ReviewLayout {
    #[default]
    Paired,
    Shortcut,
    SideBySide,
}

impl ReviewLayout {
    pub const ALL: [Self; 3] = [Self::Paired, Self::Shortcut, Self::SideBySide];

    pub fn id(self) -> &'static str {
        match self {
            Self::Paired => "paired",
            Self::Shortcut => "shortcut",
            Self::SideBySide => "side-by-side",
        }
    }
}

impl Layout {
    pub const ALL: [Self; 3] = [Self::Sidebar, Self::Rail, Self::Tabs];

    pub fn id(self) -> &'static str {
        match self {
            Self::Sidebar => "sidebar",
            Self::Rail => "rail",
            Self::Tabs => "tabs",
        }
    }
}

impl Settings {
    pub fn toggle_compact_files(&mut self) {
        self.compact_files = !self.compact_files;
        self.save_layout();
    }

    pub fn save_layout(&self) {
        crate::theme::store::save_layout(self.layout, self.compact_files, self.review_layout);
    }

    /// The chosen theme, or the stock one when it no longer exists.
    pub fn theme(&self) -> &crate::theme::Theme {
        self.custom_themes
            .iter()
            .find(|t| t.id == self.theme_id)
            .or_else(|| crate::theme::preset(&self.theme_id))
            .unwrap_or(&crate::theme::presets()[0])
    }

    /// The chosen theme when it's a custom one (the only kind that can be edited).
    pub fn custom_theme_mut(&mut self) -> Option<&mut crate::theme::Theme> {
        let id = self.theme_id.clone();
        self.custom_themes.iter_mut().find(|t| t.id == id)
    }
}

/// What the single toolbar sync button offers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SyncState {
    /// Nothing to do: "Fetch origin".
    Idle { last_fetched: String },
    /// Local commits to push: "Push origin ↑n".
    Ahead(usize),
    /// Remote commits to pull: "Pull origin ↓n".
    Behind(usize),
    /// Branch not on origin yet: "Publish branch".
    Unpublished,
    /// Mock operation in flight, e.g. "Pushing…".
    InProgress(&'static str),
}

/// What is waiting on the user for the checked-out branch (see `State::next_action`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NextAction {
    /// Local changes to commit.
    Commit,
    /// Local commits to push: "Push origin ↑n".
    Push(usize),
    /// Remote commits to pull: "Pull origin ↓n".
    Pull(usize),
    /// Branch not on origin yet.
    Publish,
    /// Pushed work with no pull request yet.
    CreatePr,
    /// Nothing is waiting on the user.
    None,
}

/// A mock network-ish operation, completed by `poll` after a fake delay.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MockOp {
    Push,
    Pull,
    Fetch,
    Publish,
}

impl MockOp {
    pub fn progress_label(&self) -> &'static str {
        match self {
            MockOp::Push => "Pushing…",
            MockOp::Pull => "Pulling…",
            MockOp::Fetch => "Fetching…",
            MockOp::Publish => "Publishing…",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Toast {
    pub id: u64,
    pub message: String,
    pub is_error: bool,
    /// Clock time it disappears.
    pub until: f64,
}

// ---------------------------------------------------------------------------
// State

pub struct State {
    pub local: crate::local::Workspace,
    pub remotes: crate::remotes::Remotes,
    pub route: Route,
    pub sidebar_visible: bool,
    pub diff_mode: DiffMode,

    pub repos: Vec<Repo>,
    pub active_repo: usize,
    pub account: Account,

    pub branches: Vec<Branch>,
    /// Index into `branches` of the checked-out branch.
    pub current_branch: usize,

    pub changes: Vec<ChangedFile>,
    /// Newest first.
    pub commits: Vec<Commit>,
    pub pull_requests: Vec<PullRequest>,
    /// PR selected in the PR view (others set it to deep-link a PR).
    pub selected_pr: Option<u32>,

    pub last_fetched: String,
    /// Mock op in flight and when it completes.
    pub op: Option<(MockOp, f64)>,

    pub toasts: Vec<Toast>,
    next_toast: u64,

    /// App-level connections are independent of the checkout and its Git author.
    pub accounts: crate::accounts::Accounts,
    /// The guided review in progress (Route::Review).
    pub review: Option<crate::guide::Review>,
    pub stashes: Vec<Stash>,
    pub tags: Vec<Tag>,
    /// The repository's AutoWiki (Route::AutoWiki).
    pub autowiki: crate::autowiki::Wiki,
    /// Set while a merge has stopped on conflicts.
    pub merge: Option<MergeInProgress>,
    /// The merge Apps this Slice set up, their status, logs and Set up merge App.
    pub merge_apps: crate::merge_app::MergeApps,
    /// The API Bot Apps (`slice-api`) this Slice set up, preserved across repository switches.
    pub api_apps: crate::api_app::ApiApps,
    /// The open repository's API Bot state (Route::ApiBot).
    pub api_bot: crate::api_bot::ApiBot,
    pub settings: Settings,
    /// The reviewer's connectors, their send log, and a send in progress.
    pub connectors: crate::connectors::Connectors,
    pub automations: crate::automations::engine::Runtime,

    // View-local state, one per area. Each is owned by that area's file.
    pub sidebar_ui: views::sidebar::SidebarUi,
    pub toolbar_ui: views::toolbar::ToolbarUi,
    pub changes_ui: views::changes::ChangesUi,
    pub history_ui: views::history::HistoryUi,
    pub branch_ui: views::branch::BranchUi,
    pub github: views::pull_requests::Workspace,
    pub prs_ui: views::pull_requests::PullRequestsUi,
    pub review_ui: views::review::ReviewUi,
    pub automations_ui: views::pull_requests::automations::AutomationsUi,
    pub stashes_ui: views::stashes::StashesUi,
    pub tags_ui: views::tags::TagsUi,
    pub autowiki_ui: views::autowiki::AutoWikiUi,
    pub api_bot_ui: views::api_bot::ApiBotUi,
    pub conflicts_ui: views::conflicts::ConflictsUi,
    pub settings_ui: views::settings::SettingsUi,
    /// Boxed, as `State` is moved by value and every copy takes stack.
    pub add_repo_ui: Box<views::add_repo::AddRepoUi>,
    /// Expanded unchanged lines and gutter drags, for every diff (`views/diff.rs`).
    pub diff_ui: views::diff::DiffUi,
    /// In-app debugger & profiler drawer (`views/profiler.rs`).
    pub profiler_ui: views::profiler::ProfilerUi,
}

impl State {
    pub fn is_local(&self) -> bool {
        self.local.target.is_some()
    }

    pub fn save_prefs(&self) {
        crate::prefs::save(self);
    }

    pub fn set_diff_mode(&mut self, mode: DiffMode) {
        if self.diff_mode != mode {
            self.diff_mode = mode;
            self.save_prefs();
        }
    }

    pub fn toggle_diff_mode(&mut self) {
        let next = match self.diff_mode {
            DiffMode::Unified => DiffMode::Split,
            DiffMode::Split => DiffMode::Unified,
        };
        self.set_diff_mode(next);
    }

    /// Construct `State` on the heap so callers like `local::activate` don't hold a second
    /// full `State` on the stack alongside `State::new()`'s frame in unoptimized debug builds.
    #[inline(never)]
    pub fn new_boxed() -> Box<Self> {
        Box::new(Self::new())
    }

    pub fn new() -> Self {
        let mut repos = crate::mock::repos();
        let mut state = Self {
            local: crate::local::Workspace::init(&mut repos),
            route: Route::Changes,
            sidebar_visible: true,
            diff_mode: DiffMode::Unified,
            repos,
            active_repo: 0,
            account: crate::mock::account(),
            branches: crate::mock::branches(),
            current_branch: 0,
            changes: crate::mock::changes(),
            commits: crate::mock::commits(),
            pull_requests: crate::mock::pull_requests(),
            selected_pr: None,
            last_fetched: "2 min ago".into(),
            op: None,
            toasts: Vec::new(),
            next_toast: 0,
            accounts: Default::default(),
            remotes: Default::default(),
            review: None,
            stashes: crate::mock::stashes(),
            tags: crate::mock::tags(),
            autowiki: crate::autowiki::Wiki::in_memory(crate::mock_autowiki::pages(crate::autowiki::now())),
            merge: None,
            merge_apps: crate::merge_app::MergeApps::load(),
            api_apps: crate::api_app::ApiApps::load(),
            api_bot: crate::api_bot::ApiBot::demo(),
            settings: {
                // Themes and user preferences are real settings from disk.
                let mut st = crate::mock::settings();
                (st.layout, st.compact_files, st.review_layout) = crate::theme::store::load_layout();
                st.custom_themes = crate::theme::store::load_custom();
                if let Some(id) = crate::theme::store::load_active() {
                    st.theme_id = id;
                }
                st
            },
            connectors: crate::connectors::Connectors::load(),
            automations: Default::default(),
            sidebar_ui: Default::default(),
            toolbar_ui: Default::default(),
            changes_ui: Default::default(),
            history_ui: Default::default(),
            branch_ui: Default::default(),
            github: Default::default(),
            prs_ui: Default::default(),
            review_ui: Default::default(),
            automations_ui: Default::default(),
            stashes_ui: Default::default(),
            tags_ui: Default::default(),
            autowiki_ui: Default::default(),
            api_bot_ui: Default::default(),
            conflicts_ui: Default::default(),
            settings_ui: Default::default(),
            add_repo_ui: Default::default(),
            diff_ui: Default::default(),
            profiler_ui: Default::default(),
        };
        crate::prefs::apply(&mut state);
        state
    }

    pub fn repo(&self) -> &Repo {
        &self.repos[self.active_repo]
    }

    pub fn branch(&self) -> &Branch {
        &self.branches[self.current_branch]
    }

    pub fn branch_mut(&mut self) -> &mut Branch {
        &mut self.branches[self.current_branch]
    }

    pub fn included_count(&self) -> usize {
        self.changes.iter().filter(|c| c.included).count()
    }

    /// Unpushed commits on the checked-out branch (0 when it is level with origin).
    pub fn unpushed_count(&self) -> usize {
        self.history().iter().filter(|&&i| self.is_unpushed(&self.commits[i])).count()
    }

    /// Whether `c` (in the current branch's history) still needs pushing. One rule for
    /// every view: the commit is marked unpushed AND the branch is ahead of origin.
    pub fn is_unpushed(&self, c: &Commit) -> bool {
        if self.is_local() { return c.unpushed; }
        c.unpushed && self.branch().ahead > 0 && self.branch().name != "main"
    }

    /// Mock: the newest commits of `commits` that are the feature branch's own work (up to
    /// the first merged pull request). Main's history is `commits` without them.
    pub fn feature_commit_count(&self) -> usize {
        if self.is_local() { return self.commits.iter().take_while(|c| c.unpushed).count(); }
        self.commits
            .iter()
            .take_while(|c| !c.summary.starts_with("Merge pull request"))
            .count()
    }

    /// Indices into `commits` that make up the checked-out branch's history, newest first.
    /// On `main` that excludes the feature branch's own commits (mock history is shared).
    pub fn history(&self) -> Vec<usize> {
        let start = if !self.is_local() && self.branch().name == "main" {
            self.feature_commit_count()
        } else {
            0
        };
        (start..self.commits.len()).collect()
    }

    /// The ONE thing waiting on the user for the checked-out branch, in priority order.
    /// Every surface reads this: the toolbar sync button, the Branch Briefing, the Changes
    /// commit box and empty states. Only the surface showing it may be accented.
    pub fn next_action(&self) -> NextAction {
        if self.included_count() > 0 {
            return NextAction::Commit;
        }
        match self.sync_state() {
            SyncState::Unpublished => return NextAction::Publish,
            SyncState::Behind(n) => return NextAction::Pull(n),
            SyncState::Ahead(n) => return NextAction::Push(n),
            SyncState::InProgress(_) => return NextAction::None,
            SyncState::Idle { .. } => {}
        }
        if !self.changes.is_empty() {
            return NextAction::Commit;
        }
        let b = self.branch();
        if !self.is_local() && b.name != "main" && b.pull_request.is_none() && self.feature_commit_count() > 0 {
            return NextAction::CreatePr;
        }
        NextAction::None
    }

    pub fn waiting_on_you(&self) -> impl Iterator<Item = &PullRequest> {
        self.pull_requests.iter().filter(|p| p.review_requested && !p.mine)
    }

    pub fn your_prs(&self) -> impl Iterator<Item = &PullRequest> {
        self.pull_requests.iter().filter(|p| p.mine)
    }

    /// What the single toolbar sync button should offer right now.
    pub fn sync_state(&self) -> SyncState {
        if let Some(label) = self.local.progress {
            return SyncState::InProgress(label);
        }
        if self.local.target.as_ref().is_some_and(|t| t.remote.is_none() || t.detached || t.head.is_empty()) {
            return SyncState::Idle { last_fetched: self.last_fetched.clone() };
        }
        if let Some((op, _)) = &self.op {
            return SyncState::InProgress(op.progress_label());
        }
        let b = self.branch();
        if !b.published {
            SyncState::Unpublished
        } else if b.behind > 0 {
            SyncState::Behind(b.behind)
        } else if b.ahead > 0 {
            SyncState::Ahead(b.ahead)
        } else {
            SyncState::Idle {
                last_fetched: self.last_fetched.clone(),
            }
        }
    }

    pub fn navigate(&mut self, route: Route) {
        if self.route != route {
            crate::profiler::event(
                crate::profiler::FlowCategory::Nav,
                "navigate",
                format!("{:?} -> {:?}", self.route, route),
            );
        }
        views::settings::flush(self);
        self.route = route;
    }

    /// Open the PR view on one pull request.
    pub fn open_pull_request(&mut self, number: u32) {
        let filter = match self.pull_requests.iter().find(|p| p.number == number) {
            Some(p) if p.mine => PrFilter::Yours,
            _ => PrFilter::WaitingOnYou,
        };
        if let Some(p) = self.pull_requests.iter_mut().find(|p| p.number == number) {
            p.unread = false;
        }
        self.selected_pr = Some(number);
        self.route = Route::PullRequests(filter);
    }

    /// Show a toast for ~3 s.
    pub fn toast(&mut self, message: impl Into<String>, is_error: bool, tx: &mut Tx) {
        let until = tx.clock() + 3.0;
        self.toasts.push(Toast {
            id: self.next_toast,
            message: message.into(),
            is_error,
            until,
        });
        self.next_toast += 1;
        tx.wake_at(until);
    }

    /// Start a mock op that completes after `secs` (ignored if one is running).
    pub fn run_op(&mut self, op: MockOp, secs: f64, tx: &mut Tx) {
        if self.op.is_some() {
            return;
        }
        let due = tx.clock() + secs;
        self.op = Some((op, due));
        tx.wake_at(due);
    }
}

/// `AppSpec::poll`: expire toasts and complete due mock ops.
pub fn poll(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    macro_rules! step {
        ($name:literal, $expr:expr) => {{
            let t0 = crate::profiler::poll_start();
            let c = $expr;
            crate::profiler::poll_finish($name, t0, c);
            c
        }};
    }
    let mut changed = step!("local", crate::local::poll(s, now, tx));
    #[cfg(any(target_os = "macos", all(test, unix)))]
    { changed |= step!("updates", crate::updates::poll(now, tx)); }
    let before = s.toasts.len();
    s.toasts.retain(|t| t.until > now);
    changed |= s.toasts.len() != before;
    changed |= step!("pull_requests", views::pull_requests::poll(s, now, tx));
    changed |= step!("automations", crate::automations::engine::poll(s, now, tx));
    changed |= step!("automations_ui", views::pull_requests::automations::poll(s, now, tx));
    changed |= step!("review", views::review::poll(s, now, tx));
    changed |= step!("tags", views::tags::poll(s, now, tx));
    changed |= step!("autowiki_drafts", views::autowiki::drafts::poll(s, now, tx));
    changed |= step!("autowiki_first", crate::autowiki::first::poll(s, now, tx));
    changed |= step!("autowiki_update", crate::autowiki::update::poll(s, now, tx));
    changed |= step!("autowiki_ui", views::autowiki::poll(s, now, tx));
    changed |= step!("review_dialogs", views::review::dialogs::poll(s, now, tx));
    changed |= step!("review_deep_read", views::review::deep_read::poll(s, now, tx));
    changed |= step!("accounts", crate::accounts::poll(s, now, tx));
    changed |= step!("add_repo", views::add_repo::poll(s, now, tx));
    changed |= step!("remotes", crate::remotes::poll(s, now, tx));
    changed |= step!("settings", views::settings::poll(s, now, tx));
    changed |= step!("merge_app", crate::merge_app::poll(s, now, tx));
    changed |= step!("api_app", crate::api_app::poll(s, now, tx));
    changed |= step!("api_bot", crate::api_bot::poll(s, now, tx));
    if let Some((op, due)) = s.op.clone() {
        if now >= due {
            s.op = None;
            views::toolbar::complete_op(s, op, tx);
            changed = true;
        }
    }
    changed
}
