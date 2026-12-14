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
    GuidedReview,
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiffMode {
    Unified,
    Split,
}

// ---------------------------------------------------------------------------
// Domain (mock)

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
pub struct Branch {
    pub name: String,
    /// Commits ahead of / behind its upstream.
    pub ahead: usize,
    pub behind: usize,
    /// Has an upstream on origin.
    pub published: bool,
    pub last_commit_summary: String,
    pub last_commit_age: String,
    pub author: String,
    /// Number of an open PR from this branch, if any.
    pub pull_request: Option<u32>,
}

/// Mock data does not produce every status yet; the views handle all of them.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileStatus {
    Added,
    Modified,
    Deleted,
    Renamed,
}

/// One file's change as unified diff text (hunks only, starting at `@@`).
/// Render with `rune_kit::diff` (see `views/diff.rs`).
#[derive(Clone, Debug)]
pub struct FileDiff {
    /// Blob for this side of a GitHub file change, when supplied.
    pub blob: Option<String>,
    pub path: String,
    pub unified: String,
    /// The whole file after the change, when known: lets a diff expand the unchanged
    /// lines around its hunks (the text before the change is derived from it and the
    /// hunks, see `views::diff::model`).
    pub head: Option<std::sync::Arc<str>>,
}

impl FileDiff {
    pub fn new(path: &str, unified: &str) -> Self {
        Self {
            blob: None,
            path: path.into(),
            unified: unified.into(),
            head: None,
        }
    }

    /// The same diff with its whole file known: `around` is the unchanged code before
    /// the first hunk, between each pair of hunks, and after the last (`hunks + 1`
    /// pieces, each a run of whole lines, `""` for none). The hunks' own lines are
    /// woven in, so the file always agrees with the diff.
    pub fn around(mut self, around: &[&str]) -> Self {
        self.head = Some(crate::views::diff::model::assemble_head(&self.unified, around).into());
        self
    }

    /// The whole file before the change, when [`Self::head`] is known.
    pub fn base(&self) -> Option<String> {
        crate::views::diff::model::base_of(self)
    }
    pub fn additions(&self) -> usize {
        self.unified.lines().filter(|l| l.starts_with('+') && (self.unified.starts_with("@@") || !l.starts_with("+++"))).count()
    }
    pub fn deletions(&self) -> usize {
        self.unified.lines().filter(|l| l.starts_with('-') && (self.unified.starts_with("@@") || !l.starts_with("---"))).count()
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

#[derive(Clone, Debug)]
pub struct Commit {
    pub sha: String,
    pub summary: String,
    pub description: String,
    pub author: String,
    pub author_initials: String,
    pub age: String,
    /// Not yet pushed to origin.
    pub unpushed: bool,
    pub tags: Vec<String>,
    pub files: Vec<FileDiff>,
    /// Per-file line counts read without the patch (local repositories load patches only
    /// for the open commit). `None` until read; the demo derives them from `files`.
    pub stats: Option<Vec<FileStat>>,
}

impl Commit {
    pub fn short_sha(&self) -> &str {
        &self.sha[..7.min(self.sha.len())]
    }

    /// The changed files with their line counts, or `None` while they are still being read.
    pub fn file_stats(&self) -> Option<std::borrow::Cow<'_, [FileStat]>> {
        if let Some(stats) = &self.stats {
            return Some(std::borrow::Cow::Borrowed(stats));
        }
        (!self.files.is_empty()).then(|| {
            std::borrow::Cow::Owned(
                self.files.iter().map(|f| FileStat { path: f.path.clone(), additions: f.additions(), deletions: f.deletions() }).collect(),
            )
        })
    }

    /// The pull request a merge or squash commit names: "Merge pull request #12 …" or "… (#12)".
    pub fn pull_request(&self) -> Option<u32> {
        let s = &self.summary;
        let digits = |t: &str| {
            let n: String = t.chars().take_while(char::is_ascii_digit).collect();
            n.parse().ok()
        };
        if let Some(rest) = s.strip_prefix("Merge pull request #") {
            return digits(rest);
        }
        let open = s.strip_suffix(')')?.rfind("(#")?;
        digits(&s[open + 2..])
    }
}

/// One file of a commit with its added and deleted line counts (binary files count 0).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileStat {
    pub path: String,
    pub additions: usize,
    pub deletions: usize,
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
}

#[derive(Clone, Debug)]
pub struct PrComment {
    pub author: String,
    pub author_initials: String,
    pub age: String,
    pub body: String,
    /// (path, line) for inline review comments.
    pub location: Option<(String, u32)>,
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
    /// Opened by you.
    pub mine: bool,
    pub unread: bool,
    pub comments: Vec<PrComment>,
    pub files: Vec<FileDiff>,
}

#[derive(Clone, Debug)]
pub struct Account {
    pub login: String,
    pub initials: String,
    pub host: String,
}

#[derive(Clone, Debug)]
pub struct Stash {
    /// `stash@{0}` is newest.
    pub index: usize,
    pub message: String,
    pub branch: String,
    pub age: String,
    pub files: Vec<FileDiff>,
}

#[derive(Clone, Debug)]
pub struct Tag {
    pub name: String,
    pub sha: String,
    /// Annotated tag message ("" for lightweight).
    pub message: String,
    pub tagger: String,
    pub age: String,
    /// Exists on origin.
    pub pushed: bool,
}

/// One saved version of an AutoWiki page: its title and Markdown body at that point.
#[derive(Clone, Debug)]
pub struct AutoWikiRevision {
    /// Unique across the AutoWiki; grows with every save.
    pub id: u32,
    pub title: String,
    /// Markdown with `[[Page name]]` links between pages.
    pub body: String,
    pub author: String,
    pub author_initials: String,
    pub age: String,
    /// The edit summary ("" when none was given).
    pub summary: String,
}

/// A page of the repository's AutoWiki. `revisions` run oldest first; the last is the page.
#[derive(Clone, Debug)]
pub struct AutoWikiPage {
    pub id: u32,
    /// Page-list group ("Start here", "Engineering", …) and position within it.
    pub section: String,
    pub order: u32,
    pub revisions: Vec<AutoWikiRevision>,
}

impl AutoWikiPage {
    /// The current revision.
    pub fn current(&self) -> &AutoWikiRevision {
        self.revisions.last().expect("an AutoWiki page has at least one revision")
    }
    pub fn title(&self) -> &str {
        &self.current().title
    }
    pub fn body(&self) -> &str {
        &self.current().body
    }
}

/// How a conflicted file was resolved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resolution {
    Ours,
    Theirs,
    Both,
    /// Edited by hand.
    Manual,
}

/// One conflict block inside a file.
#[derive(Clone, Debug)]
pub struct ConflictHunk {
    /// Line in the merged file where the block starts.
    pub line: u32,
    pub ours: String,
    pub theirs: String,
    pub resolution: Option<Resolution>,
}

#[derive(Clone, Debug)]
pub struct ConflictFile {
    pub path: String,
    pub hunks: Vec<ConflictHunk>,
}

impl ConflictFile {
    pub fn resolved(&self) -> bool {
        self.hunks.iter().all(|h| h.resolution.is_some())
    }
}

/// A merge (or pull) that stopped on conflicts.
#[derive(Clone, Debug)]
pub struct MergeInProgress {
    /// Branch being merged in ("origin/main").
    pub from: String,
    /// Branch checked out.
    pub into: String,
    pub files: Vec<ConflictFile>,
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
    /// Pages of the repository's AutoWiki (Route::AutoWiki), in no particular order.
    pub autowiki: Vec<AutoWikiPage>,
    /// Set while a merge has stopped on conflicts.
    pub merge: Option<MergeInProgress>,
    pub settings: Settings,

    // View-local state, one per area. Each is owned by that area's file.
    pub sidebar_ui: views::sidebar::SidebarUi,
    pub toolbar_ui: views::toolbar::ToolbarUi,
    pub changes_ui: views::changes::ChangesUi,
    pub history_ui: views::history::HistoryUi,
    pub branch_ui: views::branch::BranchUi,
    pub github: views::pull_requests::Workspace,
    pub prs_ui: views::pull_requests::PullRequestsUi,
    pub review_ui: views::review::ReviewUi,
    pub stashes_ui: views::stashes::StashesUi,
    pub tags_ui: views::tags::TagsUi,
    pub autowiki_ui: views::autowiki::AutoWikiUi,
    pub conflicts_ui: views::conflicts::ConflictsUi,
    pub settings_ui: views::settings::SettingsUi,
    pub add_repo_ui: views::add_repo::AddRepoUi,
    /// Expanded unchanged lines and gutter drags, for every diff (`views/diff.rs`).
    pub diff_ui: views::diff::DiffUi,
}

impl State {
    pub fn is_local(&self) -> bool {
        self.local.target.is_some()
    }

    pub fn new() -> Self {
        let mut repos = crate::mock::repos();
        Self {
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
            review: None,
            stashes: crate::mock::stashes(),
            tags: crate::mock::tags(),
            autowiki: crate::mock_autowiki::pages(),
            merge: None,
            settings: {
                // Themes are real settings: the ones made in Settings → Appearance, from disk.
                let mut st = crate::mock::settings();
                (st.layout, st.compact_files, st.review_layout) = crate::theme::store::load_layout();
                st.custom_themes = crate::theme::store::load_custom();
                if let Some(id) = crate::theme::store::load_active() {
                    st.theme_id = id;
                }
                st
            },
            sidebar_ui: Default::default(),
            toolbar_ui: Default::default(),
            changes_ui: Default::default(),
            history_ui: Default::default(),
            branch_ui: Default::default(),
            github: Default::default(),
            prs_ui: Default::default(),
            review_ui: Default::default(),
            stashes_ui: Default::default(),
            tags_ui: Default::default(),
            autowiki_ui: Default::default(),
            conflicts_ui: Default::default(),
            settings_ui: Default::default(),
            add_repo_ui: Default::default(),
            diff_ui: Default::default(),
        }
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
    let mut changed = crate::local::poll(s, now, tx);
    #[cfg(any(target_os = "macos", all(test, unix)))]
    { changed |= crate::updates::poll(now, tx); }
    let before = s.toasts.len();
    s.toasts.retain(|t| t.until > now);
    changed |= s.toasts.len() != before;
    changed |= views::pull_requests::poll(s, now, tx);
    changed |= views::review::poll(s, now, tx);
    changed |= views::tags::poll(s, now, tx);
    changed |= views::review::dialogs::poll(s, now, tx);
    changed |= views::review::deep_read::poll(s, now, tx);
    changed |= crate::accounts::poll(s, now, tx);
    changed |= views::add_repo::poll(s, now, tx);
    if let Some((op, due)) = s.op.clone() {
        if now >= due {
            s.op = None;
            views::toolbar::complete_op(s, op, tx);
            changed = true;
        }
    }
    changed
}
