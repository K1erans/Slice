//! The live merge queue for the connected repository (AM-14, AM-15, AM-20).
//!
//! After each inbox refresh, one background read takes the rules file and the review settings file from the default
//! branch and every open pull request's facts, fills a [`Snapshot`] per pull request, and judges it with
//! [`rules::decide`] against the shared rules and the viewer's personal merge rules.
//!
//! Shared verdicts use the repository's `.github/slice-review.yml`, or the built-in settings when it has none, as the
//! merge App does. Personal rules, Automations and the review tools' specialists ([`review_settings`]) use the file
//! too, and this device's sensitive paths when there is none. A pull request whose lists GitHub couldn't give in full
//! waits rather than being judged on part of them. Jev results and when the App first saw the head come from the
//! merge App's report on the head ([`slice_core::rules::app_report`]), from an App the queue trusts; a statement of
//! the viewer's personal rules that no shared rule applying to the pull request names is scored by Slice itself
//! ([`jev`]). The Merge button re-reads its pull request
//! at the latest head, judges it again, and merges with that head pinned.
//!
//! A merge moves the base branch, and GitHub then works out again whether the other pull requests can merge. The first
//! good read after a merge made here shows at once, and the pull requests GitHub was still working out are asked about
//! once more, [`SETTLE_MS`] later ([`MergeQueue::settle`]).
//!
//! Tests never reach GitHub: under `cfg(test)` no read or merge starts outside the inbox fixture.

use crate::github::{self, Fetched, PrRead, Repo, RulesRead};
use crate::state::{PullRequest, State};
use slice_core::rules::app_report::AppReport;
use slice_core::rules::{
    self, Decision, MergeRule, Mode, ParseError, ReviewSettings, RulesFile, SettingsFile, Snapshot,
    Verdict,
};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::thread::JoinHandle;
use std::time::Duration;

mod facts;
mod jev;

#[cfg(test)]
pub(crate) use facts::read_both_ways;
use facts::{Cache, Facts, Trust};
pub(crate) use jev::NO_KEY as JEV_NO_KEY;

/// How long GitHub gets to work out whether pull requests can merge after a merge, before they are asked about again.
/// Tests wait less, and set their own.
pub(crate) static SETTLE_MS: AtomicU64 = AtomicU64::new(if cfg!(test) { 50 } else { 2000 });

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
    /// The Jev statements the Your steps panel shows, by personal rule name: each personal rule's statements. Set each
    /// time the queue is judged. Which statements Slice scores is decided per pull request: those no shared rule that
    /// applies to it names ([`Local::fill`]); the App's report gives the rest.
    pub jev_rules: Vec<(String, Vec<rules::JevStatement>)>,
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
    /// A merge from here went through: the next good read that starts after it asks again about what GitHub was still
    /// working out.
    settle: bool,
    /// That second ask. Dropping it ends its wait, and nothing is asked.
    settling: Option<(Sender<()>, JoinHandle<Settled>)>,
    merge: Option<JoinHandle<Step>>,
    cache: Cache,
    /// What the last read found beside each pull request's snapshot.
    beside: HashMap<u32, Beside>,
    /// The failed merge on show: its pull request's head and shared verdict when it failed. The note clears when
    /// either changes.
    failed: Option<(u32, String, Option<Verdict>)>,
    /// Personal rules' Jev statements, scored by Slice.
    pub(crate) jev: jev::Personal,
}

/// What the queue keeps of one pull request beside its snapshot, for judging it again without reading.
#[derive(Clone, Debug, Default)]
struct Beside {
    /// What its files were read against ([`facts::base_key`]).
    base: String,
    /// The merge base its diff starts from, once read: where personal Jev reads removed lines, and what it keys the
    /// head's work by.
    merge_base: Option<String>,
    /// The read asked GitHub for the merge base and got no answer; the next read or a Re-run asks again.
    merge_base_unread: bool,
    /// The lists GitHub couldn't give in full ([`PrRead::unread`]).
    unread: Vec<String>,
    /// The trusted merge App's report on its head.
    report: Option<AppReport>,
}

/// One queue read: the rules file, the review settings file and each open pull request's facts, read with or without
/// a rules file so the editor's preview of a first rule judges real facts.
struct Read {
    rules: RulesRead,
    file: RulesFile,
    settings_read: RulesRead,
    settings: SettingsFile,
    prs: Vec<(u32, PrRead)>,
    facts: Facts,
}

/// What a second ask found: the pull requests still at the head and base they were asked about at, and the facts beside
/// them.
type Settled = (Vec<(u32, PrRead)>, Facts);

/// A merge's background steps.
enum Step {
    /// Pull request `n` re-read at its latest head.
    Checked(u32, github::Result<Box<(PrRead, Facts)>>),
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

    /// Puts a read in flight whose third pull request makes its worker panic.
    #[cfg(test)]
    pub(crate) fn read_that_panics(&mut self) {
        self.loading = true;
        self.work.read = Some(std::thread::spawn(|| {
            facts::spread(&[1, 2, 3, 4, 5], |_, n| assert_ne!(*n, 3));
            Err("no worker panicked".into())
        }));
    }

    /// A read, a second ask, a merge or a personal Jev job is running: the caller polls again soon.
    pub fn busy(&self) -> bool {
        self.reading() || self.settling() || self.work.merge.is_some() || self.work.jev.busy()
    }

    /// A second ask is waiting or running.
    pub(crate) fn settling(&self) -> bool {
        self.work.settling.is_some()
    }

    /// A queue read is running.
    pub fn reading(&self) -> bool {
        self.work.read.is_some()
    }

    /// Inbox pull request `pr`'s changed files at its head, as the last read found them. `None`: not read, too many
    /// for GitHub to list, the pull request was pushed to or retargeted since, or the last read failed.
    pub(crate) fn files_of(&self, pr: &PullRequest) -> Option<&[github::FilePatch]> {
        let current = |e: &&Entry| e.number == pr.number && e.snap.base == pr.base;
        self.entries
            .iter()
            .find(current)
            .filter(|_| self.error.is_none())?;
        let base = &self.work.beside.get(&pr.number)?.base;
        let files = self.work.cache.head_files(pr.number, &pr.head_sha, base)?;
        files.changed.is_some().then_some(&files.patches)
    }

    /// Slice is scoring personal Jev statements on pull request `n`.
    pub fn jev_running(&self, n: u32) -> bool {
        self.work.jev.running(n)
    }

    /// Starts one read, or asks for another after the one running. `trust` names the App whose report counts.
    fn start(&mut self, repo: &Repo, trust: Trust) {
        if !reaches_github() {
            return;
        }
        if self.work.read.is_some() {
            self.work.again = true;
            return;
        }
        self.loading = true;
        // This read replaces a second ask, and makes its own once it lands.
        self.work.settle |= self.work.settling.take().is_some();
        let (repo, cache) = (repo.clone(), self.work.cache.clone());
        self.work.read = Some(std::thread::spawn(move || read(&repo, &cache, &trust)));
    }

    /// Asks once more, after [`SETTLE_MS`], about the pull requests GitHub was still working out in the read that just
    /// landed. An answer about another head or base is left for the next refresh, and so is a failed ask.
    fn settle(&mut self, repo: &Repo, trust: Trust) {
        let asked: HashMap<u32, (String, String)> = self
            .entries
            .iter()
            .filter(|e| e.snap.mergeable == rules::Mergeable::Unknown)
            .filter_map(|e| Some((e.number, self.work.read_at(e)?)))
            .collect();
        if asked.is_empty() {
            return;
        }
        let (repo, cache) = (repo.clone(), self.work.cache.clone());
        let (stop, stopped) = channel();
        let wait = Duration::from_millis(SETTLE_MS.load(Ordering::Relaxed));
        let job = std::thread::spawn(move || {
            if stopped.recv_timeout(wait) != Err(RecvTimeoutError::Timeout) {
                return Settled::default();
            }
            let numbers: Vec<u32> = asked.keys().copied().collect();
            let mut prs = repo.snapshots_of(&numbers).unwrap_or_default();
            prs.retain(|(n, pr)| asked[n] == (pr.snap.head.clone(), facts::base_key(pr)));
            // The cache holds their files, merge base and head time. This reads what goes by the new answer (the merge
            // App's report when it was rewritten, a new `Slice / door` poster's role) and what couldn't be read before.
            let facts = Facts::read_all(&repo, &cache, &prs, &trust);
            (prs, facts)
        });
        self.work.settling = Some((stop, job));
    }

    /// Takes what a second ask found, for the caller to judge. A row that changed since it was asked about keeps what
    /// it has.
    fn settled(&mut self, (prs, facts): Settled, login: &str) {
        self.work.cache.keep(&facts);
        for (n, pr) in prs {
            let base = facts::base_key(&pr);
            let Some(e) = self.entries.iter_mut().find(|e| e.number == n) else {
                continue;
            };
            if e.snap.mergeable != rules::Mergeable::Unknown
                || self.work.read_at(e) != Some((pr.snap.head.clone(), base.clone()))
            {
                continue;
            }
            let beside = beside(n, &pr, &facts, &self.work.cache);
            e.snap = self.work.cache.fill(n, pr.snap, &base, &facts, login);
            self.work.beside.insert(n, beside);
        }
    }
}

impl Work {
    /// The head and [`facts::base_key`] `e` was read at.
    fn read_at(&self, e: &Entry) -> Option<(String, String)> {
        Some((
            e.snap.head.clone(),
            self.beside.get(&e.number)?.base.clone(),
        ))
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
    let trust = trust(s);
    if let Some(live) = &mut s.github.live {
        live.merge.start(&live.repo, trust);
    }
    crate::views::pull_requests::auto_merge::live::app::refreshed(s);
}

/// Takes finished reads and merges. True when something changed.
pub fn poll(s: &mut State) -> bool {
    if !queue(s).is_some_and(|q| {
        landed(&q.work.read)
            || q.work
                .settling
                .as_ref()
                .is_some_and(|(_, job)| job.is_finished())
            || landed(&q.work.merge)
            || q.work.jev.landed()
    }) {
        return false;
    }
    let personal = personal(s);
    let device = device_sensitive(s);
    let trust = trust(s);
    let connected = jev_connected(s);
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
                let mine = for_decide(Some(&read.settings), device.clone());
                // `jev.skip` picks the files personal Jev reads: under a new list every head is read again.
                let before = for_decide(q.settings.as_ref(), device.clone());
                if before.in_force().jev_skip != mine.in_force().jev_skip {
                    q.work.jev.skip_changed();
                }
                let local = Local {
                    login: &live.repo.login,
                    shared: &read.settings,
                    mine: mine.in_force(),
                    personal: &personal,
                    jev: &q.work.jev,
                    connected,
                };
                q.work.beside = read
                    .prs
                    .iter()
                    .map(|(n, pr)| (*n, beside(*n, pr, &read.facts, &q.work.cache)))
                    .collect();
                q.entries = entries(&live.prs, &read, &q.work, &local);
                let bases = q
                    .work
                    .beside
                    .iter()
                    .map(|(n, b)| (*n, b.base.clone()))
                    .collect();
                q.work.cache.only(&q.entries, &bases);
                let heads = q
                    .entries
                    .iter()
                    .filter_map(|e| head_key(&q.work, e.number, &e.snap))
                    .collect();
                q.work.jev.only(&heads);
                clear_stale_failure(q);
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
            q.start(&live.repo, trust.clone());
        } else if read_ok && std::mem::take(&mut q.work.settle) {
            q.settle(&live.repo, trust.clone());
        }
        changed = true;
    }
    if let Some((_, job)) = q.work.settling.take_if(|(_, job)| job.is_finished()) {
        q.settled(job.join().unwrap_or_default(), &live.repo.login);
        changed = true;
    }
    if landed(&q.work.merge) {
        let step = q.work.merge.take().unwrap().join();
        let step = step.unwrap_or_else(|_| {
            Step::Sent(Err("The merge stopped. Refresh to check the result.".into()))
        });
        let shared = shared_file(q.settings.as_ref());
        let mine = for_decide(q.settings.as_ref(), device.clone());
        // Held aside while `checked` changes the queue, and put back after.
        let jev = std::mem::take(&mut q.work.jev);
        let local = Local {
            login: &live.repo.login,
            shared: &shared,
            mine: mine.in_force(),
            personal: &personal,
            jev: &jev,
            connected,
        };
        match step {
            Step::Checked(n, Ok(read)) => {
                let (pr, facts) = *read;
                q.work.cache.keep(&facts);
                checked(q, &live.repo, n, pr, &facts, &local);
            }
            Step::Checked(_, Err(e)) | Step::Sent(Err(e)) => fail(q, e),
            Step::Sent(Ok(())) => {
                set(q, MergeState::Merged);
                q.work.settle = true;
                q.start(&live.repo, trust);
            }
        }
        q.work.jev = jev;
        changed = true;
    }
    if q.work.jev.land() {
        changed = true;
    }
    if changed {
        judge_again(s, Some(read_ok));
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
    judge_again(s, Some(false));
}

/// Judges every entry again from the facts already read and, with `kick`, starts personal Jev for what it now lacks
/// (`Some(true)`: after a queue read, when a refused or missing key is looked for again).
fn judge_again(s: &mut State, kick: Option<bool>) {
    let personal = personal(s);
    let device = device_sensitive(s);
    let connected = jev_connected(s);
    let Some(live) = &mut s.github.live else {
        return;
    };
    let q = &mut live.merge;
    let Some(file) = q.file.clone() else { return };
    let shared = shared_file(q.settings.as_ref());
    let mine = for_decide(q.settings.as_ref(), device);
    let mut entries = std::mem::take(&mut q.entries);
    let judge = |q: &MergeQueue, entries: &mut [Entry]| {
        let local = Local {
            login: &live.repo.login,
            shared: &shared,
            mine: mine.in_force(),
            personal: &personal,
            jev: &q.work.jev,
            connected,
        };
        for e in entries {
            let beside = q.work.beside.get(&e.number).cloned().unwrap_or_default();
            let snap = std::mem::take(&mut e.snap);
            *e = local.judge(&file, e.number, snap, &beside);
        }
    };
    judge(q, &mut entries);
    q.entries = entries;
    q.jev_rules = jev_rules(&personal);
    if let Some(fresh) = kick
        && connected
        && start_jev(
            q,
            &live.repo,
            (&file, &shared),
            &personal,
            mine.in_force(),
            fresh,
        )
    {
        let mut entries = std::mem::take(&mut q.entries);
        judge(q, &mut entries);
        q.entries = entries;
    }
    clear_stale_failure(q);
}

/// Re-run on pull request `n`'s personal Jev statements: asks Jev again for its current head, whatever the cache
/// holds, and forgets a failure on show. After a failure it keeps the scores the failed attempt got.
pub fn rerun_jev(s: &mut State, n: u32) {
    let trust = trust(s);
    let Some(live) = s.github.live.as_mut() else {
        return;
    };
    let q = &mut live.merge;
    let Some(e) = q.entries.iter().find(|e| e.number == n) else {
        return;
    };
    let Some(head) = head_key(&q.work, n, &e.snap) else {
        // Without the merge base there is nothing to ask about yet: read the queue again, which asks for it.
        if q.work.beside.get(&n).is_some_and(|b| b.merge_base_unread) {
            q.start(&live.repo, trust);
        }
        return;
    };
    q.work.jev.rerun(head);
    judge_again(s, Some(true));
}

/// Whether the viewer has connected a Jev key (Settings → Guided review).
fn jev_connected(s: &State) -> bool {
    s.settings.guide.jev_key.is_some()
}

/// Pull request `n`'s head and merge base as personal Jev keys them; `None` before both are known.
fn head_key(work: &Work, n: u32, snap: &Snapshot) -> Option<jev::HeadKey> {
    let merge_base = work.beside.get(&n)?.merge_base.clone()?;
    (!snap.head.is_empty()).then(|| (n, snap.head.clone(), merge_base))
}

/// Starts a personal Jev job for every pull request whose personal steps name a statement Slice hasn't scored on its
/// head, unless one runs: statements of `personal` rules that no rule of the `shared` rules file (judged with its
/// review settings file) that applies to the pull request names. `settings` are the personal rules' review settings.
/// `fresh`: a queue read or a Re-run, so a refused or missing key is looked for again. True when it found a head
/// whose files can't be judged, so the entries need judging again.
fn start_jev(
    q: &mut MergeQueue,
    repo: &Repo,
    shared: (&RulesFile, &SettingsFile),
    personal: &[MergeRule],
    settings: &ReviewSettings,
    fresh: bool,
) -> bool {
    let fresh = fresh || q.work.jev.has_again();
    if !q.work.jev.may_start(fresh) {
        return false;
    }
    let again = q.work.jev.take_again();
    let mut asks = Vec::new();
    let mut unreadable = Vec::new();
    for e in &q.entries {
        let Some(key) = head_key(&q.work, e.number, &e.snap) else {
            continue;
        };
        // Only statements of rules that are one of the viewer's steps on this pull request, and not the App's.
        let app = app_statements(shared.0, shared.1, &e.snap);
        let mut wanted: Vec<String> = Vec::new();
        for rule in personal
            .iter()
            .filter(|r| e.decision.steps.iter().any(|step| step.rule == r.name))
        {
            for s in jev_conditions(rule) {
                if !app.contains(&s.statement) && !wanted.contains(&s.statement) {
                    wanted.push(s.statement.clone());
                }
            }
        }
        let forced = again.contains(&key);
        if wanted.is_empty() || !(forced || q.work.jev.needs(&key, &wanted)) {
            continue;
        }
        // Files not read yet wait; too many to list block in core, and nothing is sent.
        let base = q
            .work
            .beside
            .get(&e.number)
            .map(|b| b.base.as_str())
            .unwrap_or_default();
        let Some(files) = q.work.cache.head_files(key.0, &key.1, base) else {
            continue;
        };
        if files.changed.is_none() {
            continue;
        }
        match rules::jev::judged_files(files.patches.iter().map(jev::diff), settings) {
            Err(path) => unreadable.push((key, path)),
            Ok(files) => asks.push(jev::Ask {
                got: q.work.jev.got(&key),
                key,
                statements: wanted,
                files,
                forced,
            }),
        }
    }
    let marked = !unreadable.is_empty();
    for (key, path) in unreadable {
        q.work.jev.unreadable(key, path);
    }
    q.work.jev.start(repo, asks);
    marked
}

/// Which App's report the queue believes for the connected repository: the merge App this Slice set up for its
/// owner, if any.
fn trust(s: &State) -> Trust {
    let owner = s
        .github
        .live
        .as_ref()
        .map(|l| l.repo.name.split('/').next().unwrap_or_default().to_owned())
        .unwrap_or_default();
    Trust {
        app: s
            .merge_apps
            .for_owner(&owner)
            .map(|a| a.app.as_str().to_owned()),
    }
}

/// This device's sensitive paths for the connected repository (the Automations store's `Rules::sensitive`): the
/// fallback for personal rules, Automations and the review tools while the repository has no review settings file.
fn device_sensitive(s: &State) -> Vec<String> {
    crate::automations::engine::rules(s).sensitive.clone()
}

/// The review settings file as personal rules take it: the file as read, a missing one (or one not read yet)
/// standing in as this device's sensitive paths. A broken file stays broken.
fn for_decide(file: Option<&SettingsFile>, device: Vec<String>) -> SettingsFile {
    shared_file(file).or_device(device)
}

/// The review settings file as shared verdicts take it: the file as read; missing (the built-in settings, as the
/// merge App uses) when there is none or it isn't read yet.
fn shared_file(file: Option<&SettingsFile>) -> SettingsFile {
    file.cloned().unwrap_or(SettingsFile::Missing)
}

/// The review settings file for personal rules on the connected repository: the file as the queue last read it,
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
    let trust = trust(s);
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
    q.work.failed = None;
    if !reaches_github() {
        return;
    }
    let (repo, cache) = (live.repo.clone(), q.work.cache.clone());
    q.work.merge = Some(std::thread::spawn(move || {
        let read = repo.merge_snapshot(n).map(|pr| {
            let mut facts = Facts::default();
            facts.read(&repo, &cache, n, &pr, &trust);
            Box::new((pr, facts))
        });
        Step::Checked(n, read)
    }));
}

/// The viewer's personal merge rules for the connected repository (the Automations store's `Rules::merge`).
pub fn personal(s: &State) -> Vec<MergeRule> {
    crate::automations::engine::rules(s).merge.clone()
}

/// The background read: the rules file, the review settings file, every open pull request and the facts not cached.
/// A file that is there but can't be read is broken, naming it; only a failed read fails the whole read.
fn read(repo: &Repo, cache: &Cache, trust: &Trust) -> github::Result<Read> {
    let (rules, rules_unreadable) = fetched(repo.fetch_file(github::RULES_PATH)?);
    let (settings_read, settings_unreadable) = fetched(repo.fetch_file(rules::SETTINGS_PATH)?);
    let settings = match settings_unreadable {
        Some(error) => SettingsFile::Broken(error),
        None => parse_settings(settings_read.yaml.as_deref()),
    };
    let file = match (rules_unreadable, &rules.yaml) {
        (Some(error), _) => RulesFile::Broken(error),
        (None, None) => RulesFile::Missing,
        (None, Some(yaml)) => match rules::parse(yaml, rules::ParseOptions::default()) {
            Ok(parsed) => RulesFile::Rules(parsed),
            Err(error) => RulesFile::Broken(error),
        },
    };
    let prs = repo.merge_snapshots()?;
    let facts = Facts::read_all(repo, cache, &prs, trust);
    Ok(Read {
        rules,
        file,
        settings_read,
        settings,
        prs,
        facts,
    })
}

/// A fetched file as read, and, when it can't be read, why as an error on its first line (as the merge App reports
/// it).
fn fetched(file: Fetched) -> (RulesRead, Option<ParseError>) {
    match file {
        Fetched::Read(read) => (read, None),
        Fetched::Unreadable { read, why } => (
            read,
            Some(ParseError {
                line: 1,
                column: 1,
                message: why,
            }),
        ),
    }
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

/// What only this machine knows: who is looking, the review settings shared and personal rules each use, and the
/// personal rules.
struct Local<'a> {
    login: &'a str,
    /// The file as read; missing is the built-in settings, as the merge App uses.
    shared: &'a SettingsFile,
    /// The settings in force for personal rules: the file, or this device's sensitive paths when it is missing.
    mine: &'a ReviewSettings,
    personal: &'a [MergeRule],
    /// Personal Jev scores.
    jev: &'a jev::Personal,
    /// The viewer has connected a Jev key.
    connected: bool,
}

/// The Jev reason while the merge App hasn't reported on the head.
pub(crate) const APP_JEV: &str = "Checked by the merge App";

/// A personal Jev statement's reason while GitHub hasn't said where the pull request branches from.
const MERGE_BASE_UNREAD: &str = "Slice couldn't read where this pull request branches from. It tries again on the \
     next refresh, or Re-run to try now.";

impl Local<'_> {
    /// Sets the facts that come from this machine rather than from GitHub: each Jev statement a shared rule that
    /// applies names takes its result from the App's `report` on the head when it has one, and otherwise waits on
    /// the App. Any other statement a personal rule names (the App never reports it) takes what Slice scored on
    /// `head`, or says why it can't be scored when `beside` holds no merge base because GitHub gave none.
    fn fill(
        &self,
        snap: &mut Snapshot,
        statements: &[Statement],
        report: Option<&AppReport>,
        head: Option<&jev::HeadKey>,
        beside: &Beside,
    ) {
        snap.jev = statements
            .iter()
            .map(|(statement, shared)| {
                let state = if *shared {
                    report
                        .and_then(|r| r.jev.iter().find(|j| j.statement == *statement))
                        .map(|j| j.state.clone())
                        .unwrap_or_else(|| rules::JevState::Unavailable(APP_JEV.into()))
                } else {
                    match head {
                        Some(head) => self.jev.state(head, statement, self.connected),
                        None if !self.connected => rules::JevState::Unavailable(jev::NO_KEY.into()),
                        None if beside.merge_base_unread => {
                            rules::JevState::Unavailable(MERGE_BASE_UNREAD.into())
                        }
                        None => rules::JevState::Pending,
                    }
                };
                rules::JevResult {
                    statement: statement.clone(),
                    state,
                }
            })
            .collect();
    }

    /// Pull request `number`'s entry: `snap` (its cached facts filled) with what `beside` adds, judged. Shared rules
    /// use the shared settings, personal rules this device's; a pull request with an unread list waits.
    fn judge(&self, file: &RulesFile, number: u32, mut snap: Snapshot, beside: &Beside) -> Entry {
        let report = beside
            .report
            .as_ref()
            .filter(|r| !snap.head.is_empty() && r.head == snap.head);
        if let Some(seen) = report.and_then(|r| r.head_seen) {
            snap.head_since = snap.head_since.max(Some(seen));
        }
        let head = beside
            .merge_base
            .clone()
            .filter(|_| !snap.head.is_empty())
            .map(|merge_base| (number, snap.head.clone(), merge_base));
        let statements = statements(file, self.shared, self.personal, &snap);
        self.fill(&mut snap, &statements, report, head.as_ref(), beside);
        let mut decision = rules::decide_with_personal_settings(
            file,
            self.shared,
            self.mine,
            self.personal,
            &snap,
        );
        let judged =
            matches!(file, RulesFile::Rules(_)) && !matches!(self.shared, SettingsFile::Broken(_));
        if judged && !beside.unread.is_empty() {
            decision.shared = Some(rules::Outcome {
                verdict: Verdict::Waiting(
                    beside
                        .unread
                        .iter()
                        .map(|why| rules::Reason::waiting(rules::Id::Head, "", why.clone()))
                        .collect(),
                ),
                rule: decision.shared.and_then(|o| o.rule),
                met: vec![],
            });
        }
        Entry {
            number,
            snap,
            decision,
        }
    }
}

/// Each personal rule's Jev statements, by rule name; rules without any left out. Whether Slice or the merge App
/// scores one is decided per pull request ([`Local::fill`]); the Your steps panel shows each with its result either way,
/// so a statement a shared rule also names still shows on pull requests that shared rule doesn't apply to.
fn jev_rules(personal: &[MergeRule]) -> Vec<(String, Vec<rules::JevStatement>)> {
    personal
        .iter()
        .filter_map(|rule| {
            let mut list: Vec<rules::JevStatement> = Vec::new();
            for s in jev_conditions(rule) {
                if !list.iter().any(|known| known.statement == s.statement) {
                    list.push(s.clone());
                }
            }
            (!list.is_empty()).then(|| (rule.name.clone(), list))
        })
        .collect()
}

/// Every Jev statement `rule` asks about, in order.
fn jev_conditions(rule: &MergeRule) -> impl Iterator<Item = &rules::JevStatement> {
    rule.conditions
        .iter()
        .flat_map(|condition| match condition {
            rules::Condition::Jev(list) => list.as_slice(),
            _ => &[],
        })
}

/// The Jev statements the merge App reports on `snap`: those of each rule in `file` that applies to it under the
/// `shared` review settings file, as the App picks them (`jev_results` in `crates/slice-merge/src/poll.rs`).
fn app_statements(file: &RulesFile, shared: &SettingsFile, snap: &Snapshot) -> Vec<String> {
    let RulesFile::Rules(rules) = file else {
        return vec![];
    };
    let mut out: Vec<String> = Vec::new();
    for rule in &rules.rules {
        if !matches!(
            rules::evaluate(rule, snap, &rules.trusted, shared.in_force()),
            rules::Applies::Yes(_)
        ) {
            continue;
        }
        for s in jev_conditions(rule) {
            if !out.contains(&s.statement) {
                out.push(s.statement.clone());
            }
        }
    }
    out
}

impl MergeQueue {
    /// Whether the merge App, not Slice, scores Jev `statement` on `e`: a shared rule that applies to it names the
    /// statement ([`app_statements`]).
    pub fn app_scores(&self, e: &Entry, statement: &str) -> bool {
        self.file.as_ref().is_some_and(|file| {
            app_statements(file, &shared_file(self.settings.as_ref()), &e.snap)
                .iter()
                .any(|s| s == statement)
        })
    }

    /// The Jev statements of `step`'s rule (see [`MergeQueue::jev_rules`]).
    pub fn jev_statements(&self, step: &str) -> &[rules::JevStatement] {
        self.jev_rules
            .iter()
            .find(|(rule, _)| rule == step)
            .map_or(&[], |(_, list)| list.as_slice())
    }
}

/// A Jev statement, and whether the merge App reports it (`false`: Slice scores it).
type Statement = (String, bool);

/// Each Jev statement on `snap`, once: those the merge App reports ([`app_statements`]), then those only the
/// `personal` rules name.
fn statements(
    file: &RulesFile,
    shared: &SettingsFile,
    personal: &[MergeRule],
    snap: &Snapshot,
) -> Vec<Statement> {
    let mut out: Vec<Statement> = app_statements(file, shared, snap)
        .into_iter()
        .map(|s| (s, true))
        .collect();
    for s in personal.iter().flat_map(jev_conditions) {
        if !out.iter().any(|(known, _)| *known == s.statement) {
            out.push((s.statement.clone(), false));
        }
    }
    out
}

/// What the queue keeps of pull request `n` from one read; `cache` holds what the read found.
fn beside(n: u32, pr: &PrRead, facts: &Facts, cache: &Cache) -> Beside {
    let base = facts::base_key(pr);
    let merge_base = cache.merge_base(n, &pr.snap.head, &base).map(str::to_owned);
    Beside {
        // A read asks for the merge base whenever the cache lacks it and the head is known.
        merge_base_unread: merge_base.is_none() && !pr.snap.head.is_empty(),
        merge_base,
        base,
        unread: pr.unread.clone(),
        report: facts.reports.get(&n).cloned(),
    }
}

/// One entry per open pull request GitHub lists, in inbox order; ones the inbox doesn't list yet follow, newest
/// first. Without a rules file each is listed with no verdict.
fn entries(inbox: &[PullRequest], read: &Read, work: &Work, local: &Local) -> Vec<Entry> {
    let snaps = read.prs.iter().map(|(n, pr)| {
        let base = facts::base_key(pr);
        let snap = work
            .cache
            .fill(*n, pr.snap.clone(), &base, &read.facts, local.login);
        (*n, snap)
    });
    let place = |n: u32| {
        inbox
            .iter()
            .position(|p| p.number == n)
            .unwrap_or(usize::MAX)
    };
    let mut out: Vec<Entry> = snaps
        .map(|(number, snap)| {
            let beside = work.beside.get(&number).cloned().unwrap_or_default();
            local.judge(&read.file, number, snap, &beside)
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

/// The merge failed: shows `why` under its row until the row's head or verdict changes.
fn fail(q: &mut MergeQueue, why: String) {
    set(q, MergeState::Failed(why));
    q.work.failed = q.merging.as_ref().map(|m| {
        let (head, verdict) = row(q, m.number);
        (m.number, head, verdict)
    });
}

/// Pull request `n`'s head and shared verdict as its row shows them; empty and `None` without a row.
fn row(q: &MergeQueue, n: u32) -> (String, Option<Verdict>) {
    q.entries
        .iter()
        .find(|e| e.number == n)
        .map(|e| {
            let verdict = e.decision.shared.as_ref().map(|o| o.verdict.clone());
            (e.snap.head.clone(), verdict)
        })
        .unwrap_or_default()
}

/// Clears a failed merge's note once its row's head or verdict is no longer the one it failed on.
fn clear_stale_failure(q: &mut MergeQueue) {
    let Some((n, head, verdict)) = q.work.failed.clone() else {
        return;
    };
    let failed = q
        .merging
        .as_ref()
        .is_some_and(|m| m.number == n && matches!(m.state, MergeState::Failed(_)));
    if !failed {
        q.work.failed = None;
    } else if row(q, n) != (head, verdict) {
        q.merging = None;
        q.work.failed = None;
    }
}

/// A merge's re-read landed: judge it again, show the new verdict on its row, and merge only if it is still Ready
/// under an Ask me rule with every personal step done.
fn checked(q: &mut MergeQueue, repo: &Repo, n: u32, pr: PrRead, facts: &Facts, local: &Local) {
    let Some(file) = q.file.clone() else {
        return fail(
            q,
            "The merge rules haven't been read yet. Refresh and try again.".into(),
        );
    };
    let snap = q.work.cache.fill(
        n,
        pr.snap.clone(),
        &facts::base_key(&pr),
        facts,
        local.login,
    );
    let beside = beside(n, &pr, facts, &q.work.cache);
    let entry = local.judge(&file, n, snap, &beside);
    q.work.beside.insert(n, beside);
    let verdict = button(&entry.decision);
    let rule = entry.decision.shared.as_ref().and_then(|o| o.rule.clone());
    let (head, base) = (entry.snap.head.clone(), entry.snap.base.clone());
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
    fail(q, failed);
}
