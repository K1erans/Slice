//! The live merge queue for the connected repository (AM-14, AM-15, AM-20).
//!
//! After each inbox refresh, one background read takes the rules file and the review settings file from the default
//! branch and every open pull request's facts, fills a [`Snapshot`] per pull request, and judges it with
//! [`rules::decide`] against the shared rules and the viewer's personal merge rules.
//!
//! The review settings in force ([`review_settings`]) are the repository's `.github/slice-review.yml` when it exists
//! and parses, and this device's sensitive paths otherwise. Every consumer reads them from here: the queue,
//! Automations, the review tools' specialists. The Merge button re-reads its pull request at the latest head,
//! judges it again, and merges with that head pinned.
//!
//! Tests never reach GitHub: under `cfg(test)` no read or merge starts outside the inbox fixture.

use crate::github::{self, Repo, RulesRead};
use crate::state::{PullRequest, State};
use slice_core::rules::{
    self, Decision, MergeRule, Mode, ReviewSettings, RulesFile, SettingsFile, Snapshot,
};
use std::thread::JoinHandle;

mod facts;

use facts::{Cache, Facts};

/// The queue's state, at `Live.merge` (views/pull_requests/workspace.rs).
#[derive(Default)]
pub struct MergeQueue {
    /// The rules file as last read and parsed. `None` until the first read finishes.
    pub file: Option<RulesFile>,
    /// The file as read (text and blob sha), for the editor's diff and saving.
    pub read: Option<RulesRead>,
    /// The review settings file as last read and parsed, before the device fallback. `None` until the first read
    /// finishes.
    pub settings: Option<SettingsFile>,
    /// The review settings file as read (text and blob sha), for its editor's diff and saving.
    pub settings_read: Option<RulesRead>,
    /// One per open pull request, drafts included, in inbox order.
    pub entries: Vec<Entry>,
    /// Why the last read failed, shown above the queue. A good read clears it.
    pub error: Option<String>,
    /// A read is running.
    pub loading: bool,
    /// The Merge button's progress (AM-20). One merge at a time.
    pub merging: Option<Merging>,
    /// Reads and merges in flight, and what they remember between refreshes.
    pub(crate) work: Work,
}

/// Background work and its caches. Each (pull request, head)'s files and the time GitHub shows it from
/// ([`Snapshot::head_since`]), and each status poster's role, are read once.
#[derive(Default)]
pub(crate) struct Work {
    read: Option<JoinHandle<github::Result<Read>>>,
    /// A refresh came while a read ran: read again when it lands.
    again: bool,
    merge: Option<JoinHandle<Step>>,
    cache: Cache,
}

/// One queue read: the rules file, the review settings file and each open pull request's facts, read with or without
/// a rules file so the editor's preview of a first rule judges real facts.
struct Read {
    rules: RulesRead,
    file: RulesFile,
    settings_read: RulesRead,
    settings: SettingsFile,
    prs: Vec<(u32, Snapshot)>,
    facts: Facts,
}

/// A merge's background steps.
enum Step {
    /// Pull request `n` re-read at its latest head.
    Checked(u32, github::Result<Box<(Snapshot, Facts)>>),
    /// GitHub's answer to the merge.
    Sent(github::Result<()>),
}

/// One pull request in the queue.
#[derive(Clone, Debug)]
pub struct Entry {
    pub number: u32,
    /// The facts judged. The editor's preview evaluates draft rules against these.
    pub snap: Snapshot,
    /// Shared verdict, skipped rules, the viewer's own steps and warnings.
    pub decision: Decision,
}

/// Which group a pull request is in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Ready,
    Waiting,
    Blocked,
    /// No shared rule applies, or there's no rules file.
    NoRule,
}

/// The Merge button on one queue row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MergeButton {
    /// No button: no shared rule applies, or an automatic rule decides (the merge App merges it).
    Hidden,
    /// The winning rule is Ask me, it is Ready, and every personal step is done.
    Ready,
    /// Shown disabled, with this as its tooltip: the first reason, or the viewer's first unfinished step labelled as
    /// theirs ("Your rule Read it myself: 3 files unread").
    Disabled(String),
}

/// A Merge click in progress or finished.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Merging {
    pub number: u32,
    pub state: MergeState,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MergeState {
    /// Reading the pull request at its latest head and judging it again.
    Checking,
    /// Sent to GitHub with the head pinned.
    Merging,
    Merged,
    /// Not merged: the new verdict's reason, or GitHub's own message.
    Failed(String),
}

/// How many pull requests are in each group.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    pub ready: usize,
    pub waiting: usize,
    pub blocked: usize,
    pub no_rule: usize,
}

impl Entry {
    pub fn status(&self) -> Status {
        match self.decision.shared.as_ref().map(|o| &o.verdict) {
            Some(rules::Verdict::Ready) => Status::Ready,
            Some(rules::Verdict::Waiting(_)) => Status::Waiting,
            Some(rules::Verdict::Blocked(_)) => Status::Blocked,
            None => Status::NoRule,
        }
    }

    pub fn button(&self) -> MergeButton {
        button(&self.decision)
    }
}

/// The Merge button for `decision`.
fn button(decision: &Decision) -> MergeButton {
    let Some(outcome) = &decision.shared else {
        return MergeButton::Hidden;
    };
    if outcome.rule.as_ref().is_none_or(|r| r.mode != Mode::Ask) {
        return MergeButton::Hidden;
    }
    if let Some(reason) = outcome.verdict.reasons().first() {
        return MergeButton::Disabled(reason.text.clone());
    }
    match decision
        .steps
        .iter()
        .find(|s| s.verdict != rules::Verdict::Ready)
    {
        Some(step) => {
            let why = step
                .verdict
                .reasons()
                .first()
                .map_or("not done yet", |r| r.text.as_str());
            MergeButton::Disabled(format!("Your rule {}: {why}", step.rule))
        }
        None => MergeButton::Ready,
    }
}

impl MergeQueue {
    pub fn counts(&self) -> Counts {
        let mut c = Counts::default();
        for e in &self.entries {
            match e.status() {
                Status::Ready => c.ready += 1,
                Status::Waiting => c.waiting += 1,
                Status::Blocked => c.blocked += 1,
                Status::NoRule => c.no_rule += 1,
            }
        }
        c
    }

    #[cfg(test)]
    pub fn entry(&self, n: u32) -> Option<&Entry> {
        self.entries.iter().find(|e| e.number == n)
    }

    /// A read or a merge is running: the caller polls again soon.
    pub fn busy(&self) -> bool {
        self.work.read.is_some() || self.work.merge.is_some()
    }

    /// Starts one read, or asks for another after the one running.
    fn start(&mut self, repo: &Repo) {
        if !reaches_github() {
            return;
        }
        if self.work.read.is_some() {
            self.work.again = true;
            return;
        }
        self.loading = true;
        let (repo, cache) = (repo.clone(), self.work.cache.clone());
        self.work.read = Some(std::thread::spawn(move || read(&repo, &cache)));
    }
}

/// Whether background work may call GitHub: always, except in tests outside the inbox fixture, whose fake `gh` is
/// the only GitHub a test may reach (precedent: `crate::theme::store::config_dir`).
pub(crate) fn reaches_github() -> bool {
    !cfg!(test) || std::env::var_os("SLICE_INBOX_FIXTURE").is_some_and(|v| !v.is_empty())
}

/// The connected repository's queue, if connected.
pub fn queue(s: &State) -> Option<&MergeQueue> {
    s.github.live.as_ref().map(|l| &l.merge)
}

/// After each inbox list lands. Starts one background read unless one is running.
pub fn refreshed(s: &mut State) {
    if let Some(live) = &mut s.github.live {
        live.merge.start(&live.repo);
    }
    crate::views::pull_requests::auto_merge::live::app::refreshed(s);
}

/// Takes finished reads and merges. True when something changed.
pub fn poll(s: &mut State) -> bool {
    if !queue(s).is_some_and(|q| landed(&q.work.read) || landed(&q.work.merge)) {
        return false;
    }
    let personal = personal(s);
    let device = device_sensitive(s);
    let Some(live) = &mut s.github.live else {
        return false;
    };
    let q = &mut live.merge;
    let mut changed = false;
    let mut read_ok = false;
    if landed(&q.work.read) {
        let result = q.work.read.take().unwrap().join();
        let result = result.unwrap_or_else(|_| {
            Err("The merge queue's read stopped. Refresh to try again.".into())
        });
        q.loading = false;
        match result {
            Ok(read) => {
                q.work.cache.keep(&read.facts);
                let settings = read.settings.clone().or_device(device.clone());
                let local = Local {
                    login: &live.repo.login,
                    settings: &settings,
                    personal: &personal,
                };
                q.entries = entries(&live.prs, &read, &q.work.cache, &local);
                q.work.cache.only(&q.entries);
                q.file = Some(read.file);
                q.read = Some(read.rules);
                q.settings = Some(read.settings);
                q.settings_read = Some(read.settings_read);
                q.error = None;
                read_ok = true;
            }
            Err(e) => q.error = Some(e),
        }
        if std::mem::take(&mut q.work.again) {
            q.start(&live.repo);
        }
        changed = true;
    }
    if landed(&q.work.merge) {
        let step = q.work.merge.take().unwrap().join();
        let step = step.unwrap_or_else(|_| {
            Step::Sent(Err("The merge stopped. Refresh to check the result.".into()))
        });
        let settings = for_decide(q.settings.as_ref(), device);
        let local = Local {
            login: &live.repo.login,
            settings: &settings,
            personal: &personal,
        };
        match step {
            Step::Checked(n, Ok(read)) => {
                let (snap, facts) = *read;
                q.work.cache.keep(&facts);
                checked(q, &live.repo, n, snap, &facts, &local);
            }
            Step::Checked(_, Err(e)) | Step::Sent(Err(e)) => set(q, MergeState::Failed(e)),
            Step::Sent(Ok(())) => {
                set(q, MergeState::Merged);
                q.start(&live.repo);
            }
        }
        changed = true;
    }
    if read_ok {
        settle_shares(s);
    }
    changed
}

/// After each good queue read: settles personal merge rules shared through a pull request (Share this rule). One
/// whose name the default branch's rules file now holds is removed with its mark. A mark whose pull request is missing
/// from the open ones two reads in a row (closed without merging) clears, and the rule stays personal. A mark whose
/// personal rule is gone clears too. A broken rules file settles nothing.
pub(crate) fn settle_shares(s: &mut State) {
    use crate::automations::{engine, store::same_name};
    let old = engine::rules(s);
    let Some(q) = queue(s).filter(|_| !old.shares.is_empty()) else {
        return;
    };
    let shared: Vec<&str> = match &q.file {
        Some(RulesFile::Rules(r)) => r.rules.iter().map(|r| r.name.as_str()).collect(),
        Some(RulesFile::Missing) => Vec::new(),
        Some(RulesFile::Broken(_)) | None => return,
    };
    let landed = |name: &str| shared.iter().any(|n| same_name(n, name));
    let mut rules = old.clone();
    rules
        .merge
        .retain(|r| !(old.share_of(&r.name).is_some() && landed(&r.name)));
    let personal = rules.merge.clone();
    rules.shares.retain_mut(|m| {
        if landed(&m.rule) || !personal.iter().any(|r| same_name(&r.name, &m.rule)) {
            return false;
        }
        let open = q.entries.iter().any(|e| e.number == m.pr);
        let keep = open || !m.missing;
        m.missing = !open;
        keep
    });
    if rules != *old && engine::save_rules(s, rules).is_ok() {
        recompute(s);
    }
}

/// A background job finished.
fn landed<T>(job: &Option<JoinHandle<T>>) -> bool {
    job.as_ref().is_some_and(JoinHandle::is_finished)
}

/// Judges every entry again from the facts already read: after the personal merge rules or this device's sensitive
/// paths change.
pub fn recompute(s: &mut State) {
    let personal = personal(s);
    let device = device_sensitive(s);
    let Some(live) = &mut s.github.live else {
        return;
    };
    let q = &mut live.merge;
    let Some(file) = &q.file else { return };
    let settings = for_decide(q.settings.as_ref(), device);
    let local = Local {
        login: &live.repo.login,
        settings: &settings,
        personal: &personal,
    };
    let statements = statements(file, &personal);
    for e in &mut q.entries {
        local.fill(&mut e.snap, &statements);
        e.decision = rules::decide(file, &settings, &personal, &e.snap);
    }
}

/// This device's sensitive paths for the connected repository (the Automations store's `Rules::sensitive`): the
/// fallback while the repository has no usable review settings file.
fn device_sensitive(s: &State) -> Vec<String> {
    crate::automations::engine::rules(s).sensitive.clone()
}

/// The review settings file as [`rules::decide`] takes it: the file as read, a missing one (or one not read yet)
/// standing in as this device's sensitive paths. A broken file stays broken, so shared verdicts are Blocked.
fn for_decide(file: Option<&SettingsFile>, device: Vec<String>) -> SettingsFile {
    file.cloned()
        .unwrap_or(SettingsFile::Missing)
        .or_device(device)
}

/// The review settings file for [`rules::decide`] on the connected repository: the file as the queue last read it,
/// with this device's sensitive paths when it is missing.
pub fn settings_file(s: &State) -> SettingsFile {
    for_decide(
        queue(s).and_then(|q| q.settings.as_ref()),
        device_sensitive(s),
    )
}

/// The review settings in force, for everything but [`rules::decide`] (which takes [`settings_file`]): the
/// connected repository's `.github/slice-review.yml` when it exists and parses; the built-in defaults when it is
/// broken (as [`SettingsFile::in_force`] gives the queue's personal rules, so a pull request gets one risk tier);
/// otherwise (missing, not read yet, no repository connected) this device's sensitive paths with no Jev skips and no
/// bot templates.
pub fn review_settings(s: &State) -> ReviewSettings {
    settings_file(s).in_force().clone()
}

/// The Merge button (AM-20): reads pull request `n` at its latest head, judges it again, and merges with that head
/// pinned if it is still Ready under an Ask me rule and every personal step is done.
pub fn merge(s: &mut State, n: u32) {
    let Some(live) = &mut s.github.live else {
        return;
    };
    let q = &mut live.merge;
    if q.work.merge.is_some() {
        return;
    }
    q.merging = Some(Merging {
        number: n,
        state: MergeState::Checking,
    });
    if !reaches_github() {
        return;
    }
    let (repo, cache) = (live.repo.clone(), q.work.cache.clone());
    q.work.merge = Some(std::thread::spawn(move || {
        let read = repo.merge_snapshot(n).map(|snap| {
            let mut facts = Facts::default();
            facts.read(&repo, &cache, n, &snap);
            Box::new((snap, facts))
        });
        Step::Checked(n, read)
    }));
}

/// The viewer's personal merge rules for the connected repository (the Automations store's `Rules::merge`).
pub fn personal(s: &State) -> Vec<MergeRule> {
    crate::automations::engine::rules(s).merge.clone()
}

/// The background read: the rules file, the review settings file, every open pull request and the facts not cached.
fn read(repo: &Repo, cache: &Cache) -> github::Result<Read> {
    let rules = repo.rules_file()?;
    let settings_read = repo.repo_file(rules::SETTINGS_PATH)?;
    let settings = parse_settings(settings_read.yaml.as_deref());
    let file = match &rules.yaml {
        None => RulesFile::Missing,
        Some(yaml) => match rules::parse(yaml, rules::ParseOptions::default()) {
            Ok(parsed) => RulesFile::Rules(parsed),
            Err(error) => RulesFile::Broken(error),
        },
    };
    let mut facts = Facts::default();
    let prs = repo.merge_snapshots()?;
    for (n, snap) in &prs {
        facts.read(repo, cache, *n, snap);
    }
    Ok(Read {
        rules,
        file,
        settings_read,
        settings,
        prs,
        facts,
    })
}

/// The review settings file's text as read (`None`: there is none) as a [`SettingsFile`].
pub fn parse_settings(yaml: Option<&str>) -> SettingsFile {
    match yaml {
        None => SettingsFile::Missing,
        Some(yaml) => match rules::parse_settings(yaml) {
            Ok(settings) => SettingsFile::Settings(settings),
            Err(error) => SettingsFile::Broken(error),
        },
    }
}

/// What only this machine knows: who is looking, the review settings with the device's fallback, and the personal
/// rules.
struct Local<'a> {
    login: &'a str,
    settings: &'a SettingsFile,
    personal: &'a [MergeRule],
}

impl Local<'_> {
    /// Sets the facts that come from this machine rather than from GitHub.
    fn fill(&self, snap: &mut Snapshot, statements: &[String]) {
        snap.jev = statements
            .iter()
            .map(|statement| rules::JevResult {
                statement: statement.clone(),
                state: rules::JevState::Unavailable("Checked by the merge App".into()),
            })
            .collect();
    }
}

/// Each Jev statement any shared or personal rule names, once.
fn statements(file: &RulesFile, personal: &[MergeRule]) -> Vec<String> {
    let shared = match file {
        RulesFile::Rules(r) => r.rules.as_slice(),
        RulesFile::Missing | RulesFile::Broken(_) => &[],
    };
    let mut out: Vec<String> = Vec::new();
    for rule in shared.iter().chain(personal) {
        for condition in &rule.conditions {
            if let rules::Condition::Jev(list) = condition {
                for s in list {
                    if !out.contains(&s.statement) {
                        out.push(s.statement.clone());
                    }
                }
            }
        }
    }
    out
}

/// One entry per open pull request GitHub lists, in inbox order; ones the inbox doesn't list yet follow, newest
/// first. Without a rules file each is listed with no verdict.
fn entries(inbox: &[PullRequest], read: &Read, cache: &Cache, local: &Local) -> Vec<Entry> {
    let statements = statements(&read.file, local.personal);
    let settings = local.settings;
    let snaps = read
        .prs
        .iter()
        .map(|(n, snap)| (*n, cache.fill(*n, snap.clone(), &read.facts, local.login)));
    let place = |n: u32| {
        inbox
            .iter()
            .position(|p| p.number == n)
            .unwrap_or(usize::MAX)
    };
    let mut out: Vec<Entry> = snaps
        .map(|(number, mut snap)| {
            local.fill(&mut snap, &statements);
            let decision = rules::decide(&read.file, settings, local.personal, &snap);
            Entry {
                number,
                snap,
                decision,
            }
        })
        .collect();
    out.sort_by_key(|e| place(e.number));
    out
}

fn set(q: &mut MergeQueue, state: MergeState) {
    if let Some(m) = &mut q.merging {
        m.state = state;
    }
}

/// A merge's re-read landed: judge it again, show the new verdict on its row, and merge only if it is still Ready
/// under an Ask me rule with every personal step done.
fn checked(q: &mut MergeQueue, repo: &Repo, n: u32, snap: Snapshot, facts: &Facts, local: &Local) {
    let Some(file) = q.file.clone() else {
        return set(
            q,
            MergeState::Failed(
                "The merge rules haven't been read yet. Refresh and try again.".into(),
            ),
        );
    };
    let mut snap = q.work.cache.fill(n, snap, facts, local.login);
    local.fill(&mut snap, &statements(&file, local.personal));
    let decision = rules::decide(&file, local.settings, local.personal, &snap);
    let verdict = button(&decision);
    let rule = decision.shared.as_ref().and_then(|o| o.rule.clone());
    let (head, base) = (snap.head.clone(), snap.base.clone());
    let entry = Entry {
        number: n,
        snap,
        decision,
    };
    match q.entries.iter_mut().find(|e| e.number == n) {
        Some(old) => *old = entry,
        None => q.entries.push(entry),
    }
    let failed = match (verdict, rule) {
        (MergeButton::Ready, Some(rule)) => {
            let method = github::Method::from(rule.merge_method);
            if !repo.methods.contains(&method) {
                format!(
                    "Rule {} merges with {}, which this repository doesn't allow. Change the rule's merge method.",
                    rule.name,
                    method.label().to_lowercase()
                )
            } else {
                set(q, MergeState::Merging);
                let repo = repo.clone();
                q.work.merge = Some(std::thread::spawn(move || {
                    Step::Sent(
                        repo.apply(github::Action::Merge(method), n, &head, &base)
                            .map(|_| ()),
                    )
                }));
                return;
            }
        }
        (MergeButton::Disabled(why), _) => why,
        (_, Some(rule)) if rule.mode == Mode::Automatic => {
            format!(
                "Rule {} merges this on its own: the merge App merges it.",
                rule.name
            )
        }
        _ => "No shared rule covers this pull request at its latest commit.".into(),
    };
    set(q, MergeState::Failed(failed));
}
