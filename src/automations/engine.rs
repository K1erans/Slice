//! Runs automations for the connected inbox: detects events on each refresh, evaluates rules, queues and runs their
//! actions (in the places of [`crate::slots`]), and keeps the ledger and run log.
//!
//! The connected repository's rules and ledger load when its inbox connects. After every inbox list is applied,
//! [`refreshed`] diffs it against the ledger's `seen`, cancels runs on heads that moved, and evaluates each enabled
//! rule whose event happened. A rule needing changed files or a guide's doors waits in the ledger (`pending`) until
//! they arrive for that head. A run ended by new commits waits there too, on its old head. When a wait's head moves,
//! its rule is considered again on the new head with the same event. Only this module writes the ledger.

mod runs;

use super::eval::{self, Facts, Need, Verdict};
use super::store::{self, Ledger, LogEntry, Outcome, Pending};
use super::work::{self, Ctx, Target};
use super::{Action, Changed, Event, Rule};
use crate::connectors::Connector;
use crate::github::FilePatch;
use crate::jobs::{Store, Trigger};
use crate::state::{FileDiff, PrState, PullRequest, State};
use rune::Tx;
use std::collections::{HashMap, hash_map::Entry};
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{SystemTime, UNIX_EPOCH};

pub use runs::Worker;

/// Seconds between checks of the job store for doors that waiting rules need.
const DOORS_EVERY: f64 = 2.0;
/// Seconds between looks at running jobs.
const RUNS_EVERY: f64 = 0.5;

/// Why a run stopped because its pull request's head moved.
const NEW_COMMITS: &str = "New commits on the pull request";

#[derive(Default)]
pub struct Runtime {
    rules: store::Rules,
    /// The connected repository's ledger. `None` while no inbox is connected.
    repo: Option<Repo>,
    /// Changed files and renamed old paths per (pull request, head). `None` while being read.
    files: HashMap<(u32, String), Option<(Vec<Changed>, Vec<String>)>>,
    reads: Vec<mpsc::Receiver<FilesRead>>,
    runs: runs::Runs,
    /// When waiting rules next look for doors in the job store.
    next_doors: f64,
    /// The ledger changed since it was last written.
    dirty: bool,
    /// Replaces `work::run`.
    #[cfg(test)]
    pub worker: Option<Worker>,
    /// Replaces `<config>/automations`.
    #[cfg(test)]
    pub dir: Option<PathBuf>,
}

struct Repo {
    /// "owner/name".
    name: String,
    /// `None`: no config folder, nothing persists.
    dir: Option<PathBuf>,
    ledger: Ledger,
    /// Non-`None` when `rules.json` couldn't be read on load; refuses saves so good rules aren't overwritten.
    rules_blocked: Option<String>,
    /// Non-`None` when `ledger.json` couldn't be read on load; skips saves so the ledger isn't overwritten.
    ledger_blocked: Option<String>,
}

/// The changed files and renamed old paths of one pull request at one head, or why they couldn't be read.
type FilesRead = (u32, String, Result<(Vec<Changed>, Vec<String>), String>);

impl Runtime {
    fn folder(&self) -> Option<PathBuf> {
        #[cfg(test)]
        if let Some(dir) = &self.dir {
            return Some(dir.clone());
        }
        crate::theme::store::config_dir().map(|c| c.join("automations"))
    }

    fn worker(&self) -> Worker {
        #[cfg(test)]
        if let Some(w) = &self.worker {
            return w.clone();
        }
        runs::real()
    }

    /// Writes the ledger if it changed and its file on disk was readable when loaded.
    fn save(&mut self) {
        if let Some(Repo {
            dir: Some(dir),
            ledger,
            ledger_blocked: None,
            ..
        }) = &self.repo
            && std::mem::take(&mut self.dirty)
        {
            let _ = store::save_ledger(dir, ledger);
        }
    }

    fn enabled(&self, id: &str) -> Option<&Rule> {
        self.rules.rules.iter().find(|r| r.id == id && r.enabled)
    }

    /// The waits still looking for files or doors: not on a head their rule already fired on.
    fn open_waits(&self) -> Vec<Pending> {
        self.repo.as_ref().map_or_else(Vec::new, |r| {
            r.ledger
                .pending
                .iter()
                .filter(|w| {
                    !r.ledger
                        .fired
                        .contains(&store::fired_key(&w.rule, w.pr, &w.head))
                })
                .cloned()
                .collect()
        })
    }

    /// Finishes `run`'s entries that are still queued or running as Cancelled(`why`).
    fn cancel(&mut self, run: &runs::Run, why: &str) {
        let open: Vec<u64> = self
            .repo
            .as_ref()
            .filter(|r| r.name == run.repo)
            .map_or_else(Vec::new, |r| {
                r.ledger
                    .log
                    .iter()
                    .filter(|e| run.entries.contains(&e.id))
                    .filter(|e| matches!(e.outcome, Outcome::Queued | Outcome::Running))
                    .map(|e| e.id)
                    .collect()
            });
        for id in open {
            self.finish(&run.repo, id, Outcome::Cancelled(why.into()));
        }
    }

    /// Entry `id` was cancelled by new commits the worker saw first: its rule waits on that head for the next one.
    fn wait_for_new_head(&mut self, repo: &str, id: u64) {
        let Some(r) = self.repo.as_mut().filter(|r| r.name == repo) else {
            return;
        };
        let Some(e) = r.ledger.log.iter().find(|e| e.id == id) else {
            return;
        };
        let wait = Pending {
            rule: e.rule.clone(),
            pr: e.pr,
            head: e.head.clone(),
            event: e.event,
            since: unix_now(),
        };
        if !r.ledger.pending.iter().any(|w| same(w, &wait)) {
            r.ledger.pending.push(wait);
            self.dirty = true;
        }
    }
}

/// A file's line counts, from its patch: a file without one (a binary) counts none.
fn changed(f: &FileDiff) -> Changed {
    Changed {
        path: f.path.clone(),
        added: f.additions(),
        removed: f.deletions(),
    }
}

/// The same rule waiting on the same pull request head.
fn same(a: &Pending, b: &Pending) -> bool {
    a.rule == b.rule && a.pr == b.pr && a.head == b.head
}

/// Why a run of `old` stops when the rules become `new`, and whether a running one stops too. `None`: it goes on.
fn stopped(new: &[Rule], old: &Rule) -> Option<(&'static str, bool)> {
    match new.iter().find(|r| r.id == old.id) {
        None => Some(("Rule deleted", true)),
        Some(r) if !r.enabled => Some(("Rule turned off", true)),
        Some(r) if r != old => Some(("Rule changed", false)),
        Some(_) => None,
    }
}

/// `work::context`, counted in tests.
fn context(s: &State) -> Result<Ctx, String> {
    #[cfg(test)]
    CONTEXTS.with(|c| c.set(c.get() + 1));
    work::context(s)
}

#[cfg(test)]
thread_local! {
    static CONTEXTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// How many action contexts the engine built on this thread.
#[cfg(test)]
pub fn contexts() -> usize {
    CONTEXTS.with(|c| c.get())
}

/// The connected repository's rules and sensitive globs. The defaults when no inbox is connected.
pub fn rules(s: &State) -> &store::Rules {
    &s.automations.rules
}

/// Replaces the connected repository's rules and saves them. `Err`: a message for the editor to show.
pub fn save_rules(s: &mut State, rules: store::Rules) -> Result<(), String> {
    sync(s);
    let rt = &mut s.automations;
    let repo = rt.repo.as_mut().ok_or("Connect the pull request inbox.")?;
    if repo.rules_blocked.is_some()
        && let Some(dir) = &repo.dir
    {
        match store::try_load_rules(dir) {
            Err(e) => {
                repo.rules_blocked = Some(e.to_string());
                return Err(format!(
                    "Couldn't read the saved automations ({e}). Fix or move rules.json before saving."
                ));
            }
            Ok(disk) if disk != store::Rules::default() => {
                rt.rules = disk;
                repo.rules_blocked = None;
                crate::views::pull_requests::automations::close_editor(s);
                return Err(
                    "Reloaded the saved automations from rules.json. Review them and save again."
                        .into(),
                );
            }
            Ok(_) => {
                repo.rules_blocked = None;
            }
        }
    }
    if let Some(dir) = &repo.dir {
        store::save_rules(dir, &rules)
            .map_err(|e| format!("Couldn't save the automations. {e}"))?;
    }
    let old = std::mem::replace(&mut rt.rules, rules);
    // A rule turned off, deleted or changed stops waiting and its queued runs are cancelled; a running one stops
    // too unless the rule only changed.
    let new = &rt.rules.rules;
    let before = repo.ledger.pending.len();
    repo.ledger.pending.retain(|w| {
        old.rules
            .iter()
            .find(|r| r.id == w.rule)
            .is_some_and(|r| stopped(new, r).is_none())
    });
    rt.dirty |= repo.ledger.pending.len() != before;
    let name = repo.name.clone();
    let gone = rt.runs.take(|run, running| {
        run.repo == name && stopped(new, &run.rule).is_some_and(|(_, all)| all || !running)
    });
    for run in gone {
        if let Some((why, _)) = stopped(&rt.rules.rules, &run.rule) {
            rt.cancel(&run, why);
        }
    }
    rt.save();
    Ok(())
}

/// The connected repository's run log, newest last.
pub fn log(s: &State) -> &[LogEntry] {
    s.automations.repo.as_ref().map_or(&[], |r| &r.ledger.log)
}

/// Rules of the connected repository waiting for a head's changed files or a guide's doors, oldest first.
pub fn waiting(s: &State) -> Vec<Pending> {
    s.automations.open_waits()
}

/// `rule`'s conditions (not its event) against each pull request in the inbox, in inbox order. Files come from the
/// cache `want_files` fills; doors from the job results store.
pub fn preview(s: &State, rule: &Rule) -> Vec<(u32, Verdict)> {
    let Some(live) = s.github.live.as_ref() else {
        return Vec::new();
    };
    let store = crate::views::review::job::pr_store(s);
    let sensitive = crate::merge_queue::review_settings(s).sensitive;
    live.prs
        .iter()
        .map(|pr| {
            (
                pr.number,
                s.automations
                    .evaluate(rule, pr, &live.repo.login, store.as_ref(), &sensitive),
            )
        })
        .collect()
}

/// Starts reading the changed files of every pull request in the inbox that isn't cached for its head yet. Those the
/// merge queue has read are taken from it.
pub fn want_files(s: &mut State, tx: &mut Tx) {
    let Some(live) = &s.github.live else { return };
    for pr in &live.prs {
        let key = (pr.number, pr.head_sha.clone());
        if let Entry::Vacant(slot) = s.automations.files.entry(key)
            && let Some(files) = live.merge.files_of(pr)
        {
            let diff = |f: &FilePatch| FileDiff::new(&f.path, f.patch.as_deref().unwrap_or(""));
            let changed = files.iter().map(|f| changed(&diff(f))).collect();
            let moved_from = files.iter().filter_map(|f| f.previous.clone()).collect();
            slot.insert(Some((changed, moved_from)));
        }
    }
    let wanted = live
        .prs
        .iter()
        .map(|p| (p.number, p.head_sha.clone()))
        .collect();
    s.automations.read(&live.repo, wanted, tx);
}

/// From `state::poll`. True when something changed on screen.
pub fn poll(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    sync(s);
    let arrived = s.automations.drain_reads();
    let (updates, finished) = s.automations.runs.poll(&s.automations.worker(), &s.local.slots);
    let changed = !arrived.is_empty() || !updates.is_empty();
    for u in updates {
        let moved = u.outcome == Outcome::Cancelled(NEW_COMMITS.into());
        s.automations.finish(&u.repo, u.entry, u.outcome);
        if moved {
            s.automations.wait_for_new_head(&u.repo, u.entry);
        }
    }
    let check_doors = finished || now >= s.automations.next_doors;
    let waits = s.automations.open_waits();
    let due: Vec<&Pending> = waits
        .iter()
        .filter(|w| check_doors || arrived.contains(&(w.pr, w.head.clone())))
        .collect();
    if !due.is_empty()
        && let Ok(ctx) = context(s)
    {
        for wait in due {
            reconsider(s, &ctx, wait, false, tx);
        }
    }
    let rt = &mut s.automations;
    if check_doors {
        rt.next_doors = now + DOORS_EVERY;
    }
    if !waits.is_empty() {
        tx.wake_at(rt.next_doors);
    }
    // Files reads are short and a rule waits on them; runs take minutes, and their log can lag a moment. What the
    // evaluations above queued starts on the next poll.
    if !rt.reads.is_empty() {
        tx.wake_at(now + 0.05);
    } else if rt.runs.busy() {
        tx.wake_at(now + RUNS_EVERY);
    }
    rt.save();
    changed
}

/// What a job's header says about who started it. `None` for a manual job.
pub fn label(trigger: &Trigger) -> Option<String> {
    match trigger {
        Trigger::Manual => None,
        Trigger::Automation { name, .. } => Some(format!("Started by automation “{name}”")),
    }
}

/// The connected repository has an enabled rule: the inbox keeps refreshing off the Pull requests page.
pub fn active(s: &State) -> bool {
    let rt = &s.automations;
    let connected = s.github.live.as_ref().map(|l| &l.repo.name);
    connected.is_some()
        && rt.repo.as_ref().map(|r| &r.name) == connected
        && rt.rules.rules.iter().any(|r| r.enabled)
}

/// From the inbox after a list is applied (a refresh tick or a reload): events since the ledger's `seen`, runs on
/// moved heads cancelled, matching rules evaluated, waiting rules checked again.
pub fn refreshed(s: &mut State, tx: &mut Tx) {
    sync(s);
    let (Some(live), Ok(ctx)) = (&s.github.live, context(s)) else {
        return;
    };
    // A merged or closed PR stays listed while selected (opened by number, or merged while open): it is not in the
    // inbox, so it starts nothing.
    let prs: Vec<PullRequest> = live
        .prs
        .iter()
        .filter(|p| matches!(p.state, PrState::Open | PrState::Draft))
        .cloned()
        .collect();
    let rt = &mut s.automations;
    let Some(repo) = rt.repo.as_mut() else { return };
    let events = super::events::events(repo.ledger.seen.as_ref(), &prs);
    let seen = super::events::snapshot(repo.ledger.seen.as_ref(), &prs);
    if repo.ledger.seen.as_ref() != Some(&seen) {
        repo.ledger.seen = Some(seen);
        rt.dirty = true;
    }
    let name = repo.name.clone();
    // A wait ends when its pull request leaves the inbox; when its head moves, its rule is considered again on the
    // new head. An unknown head keeps it.
    let mut again = Vec::new();
    let before = repo.ledger.pending.len();
    repo.ledger
        .pending
        .retain(|w| match prs.iter().find(|p| p.number == w.pr) {
            None => false,
            Some(p) if p.head_sha.is_empty() || p.head_sha == w.head => true,
            Some(_) => {
                again.push((w.rule.clone(), w.pr, w.event));
                false
            }
        });
    rt.dirty |= repo.ledger.pending.len() != before;
    for pr in prs.iter().filter(|p| !p.head_sha.is_empty()) {
        let moved = |r: &runs::Run, _: bool| {
            r.repo == name && r.target.pr == pr.number && r.target.head != pr.head_sha
        };
        for run in rt.runs.take(moved) {
            rt.cancel(&run, NEW_COMMITS);
            again.push((run.rule.id, pr.number, run.event));
        }
    }
    let rules = rt.rules.rules.clone();
    let fired = events.iter().flat_map(|&(n, event)| {
        rules
            .iter()
            .filter(move |r| r.enabled && r.when == event)
            .map(move |r| (r.id.clone(), n, event))
    });
    for (id, n, event) in again.into_iter().chain(fired.collect::<Vec<_>>()) {
        if let (Some(rule), Some(pr)) = (
            s.automations.enabled(&id).cloned(),
            prs.iter().find(|p| p.number == n),
        ) {
            consider(s, &ctx, &rule, pr, event, true, tx);
        }
    }
    for wait in waiting(s) {
        reconsider(s, &ctx, &wait, true, tx);
    }
    s.automations.save();
    tx.wake_at(tx.clock() + 0.05);
}

/// Loads the connected repository's rules and ledger when the connected repository changed; forgets them when the
/// inbox disconnected. A log entry left queued or running by a Slice that quit is cancelled; its key stays fired.
fn sync(s: &mut State) {
    let name = s.github.live.as_ref().map(|l| &l.repo.name);
    let rt = &mut s.automations;
    if rt.repo.as_ref().map(|r| &r.name) == name {
        return;
    }
    rt.files.clear();
    let Some(name) = name.cloned() else {
        rt.repo = None;
        rt.rules = Default::default();
        return;
    };
    let dir = rt.folder().map(|d| store::repo_dir(&d, &name));
    let (rules, rules_blocked, mut ledger, ledger_blocked) = match dir.as_deref() {
        None => (Default::default(), None, Default::default(), None),
        Some(d) => {
            let (rules, rules_blocked) = match store::try_load_rules(d) {
                Ok(r) => (r, None),
                Err(e) => (Default::default(), Some(e.to_string())),
            };
            let (ledger, ledger_blocked) = match store::try_load_ledger(d) {
                Ok(l) => (l, None),
                Err(e) => (Default::default(), Some(e.to_string())),
            };
            (rules, rules_blocked, ledger, ledger_blocked)
        }
    };
    let owned = rt.runs.owned(&name);
    for e in ledger.log.iter_mut() {
        if matches!(e.outcome, Outcome::Queued | Outcome::Running) && !owned.contains(&e.id) {
            e.outcome = Outcome::Cancelled("Slice quit".into());
            e.at = unix_now();
            rt.dirty = true;
        }
    }
    rt.rules = rules;
    rt.repo = Some(Repo {
        name,
        dir,
        ledger,
        rules_blocked,
        ledger_blocked,
    });
    rt.save();
}

/// Evaluates a waiting rule again if it still applies to its pull request's head. `read`: start reading files it
/// still needs.
fn reconsider(s: &mut State, ctx: &Ctx, wait: &Pending, read: bool, tx: &mut Tx) {
    let Some(live) = &s.github.live else { return };
    let (Some(rule), Some(pr)) = (
        s.automations.enabled(&wait.rule).cloned(),
        live.prs
            .iter()
            .find(|p| p.number == wait.pr && p.head_sha == wait.head)
            .cloned(),
    ) else {
        return;
    };
    consider(s, ctx, &rule, &pr, wait.event, read, tx);
}

/// One enabled rule whose event happened to `pr` at its head: fires on a match unless already fired there, waits for
/// files or doors, or does nothing on a miss or when the rule's When is no longer `event` (edited while its run ran).
/// `read`: start reading the files it waits for.
fn consider(
    s: &mut State,
    ctx: &Ctx,
    rule: &Rule,
    pr: &PullRequest,
    event: Event,
    read: bool,
    tx: &mut Tx,
) {
    // A PR merged or closed while a rule waited on it, or a rule whose When changed since: its wait ends here.
    if rule.when != event || !matches!(pr.state, PrState::Open | PrState::Draft) {
        if let Some(repo) = s.automations.repo.as_mut() {
            let before = repo.ledger.pending.len();
            repo.ledger
                .pending
                .retain(|w| !(w.rule == rule.id && w.pr == pr.number && w.event == event));
            s.automations.dirty |= repo.ledger.pending.len() != before;
        }
        return;
    }
    let sensitive = crate::merge_queue::review_settings(s).sensitive;
    let Some(live) = &s.github.live else { return };
    let connectors = &s.connectors.list;
    let rt = &mut s.automations;
    let head = pr.head_sha.clone();
    let key = store::fired_key(&rule.id, pr.number, &head);
    if rt
        .repo
        .as_ref()
        .is_none_or(|r| r.ledger.fired.contains(&key))
    {
        return;
    }
    let verdict = rt.evaluate(rule, pr, &live.repo.login, ctx.store.as_ref(), &sensitive);
    let wait = Pending {
        rule: rule.id.clone(),
        pr: pr.number,
        head: head.clone(),
        event,
        since: unix_now(),
    };
    let repo = rt.repo.as_mut().unwrap();
    let pending = &mut repo.ledger.pending;
    match (
        matches!(verdict, Verdict::Waiting(_)),
        pending.iter().position(|w| same(w, &wait)),
    ) {
        (true, None) => {
            pending.push(wait);
            rt.dirty = true;
        }
        (false, Some(i)) => {
            pending.remove(i);
            rt.dirty = true;
        }
        _ => {}
    }
    match verdict {
        Verdict::Match(matched) => {
            repo.ledger.fired.insert(key);
            rt.fire(
                ctx,
                rule,
                Target {
                    pr: pr.number,
                    head,
                },
                event,
                matched,
                connectors,
            );
        }
        Verdict::Waiting(Need::Files) if read => {
            rt.read(&live.repo, vec![(pr.number, head)], tx);
        }
        Verdict::Miss(_) | Verdict::Waiting(_) => {}
    }
}

impl Runtime {
    /// `rule` against `pr`, with `sensitive` the sensitive paths in force ([`crate::merge_queue::review_settings`]).
    fn evaluate(
        &self,
        rule: &Rule,
        pr: &PullRequest,
        me: &str,
        store: Option<&Store>,
        sensitive: &[String],
    ) -> Verdict {
        let entry = self
            .files
            .get(&(pr.number, pr.head_sha.clone()))
            .and_then(|f| f.as_ref());
        let files = entry.map(|(files, _)| files.as_slice());
        let moved_from = entry.map_or(&[][..], |(_, moved)| moved.as_slice());
        let assessed = store.and_then(|st| st.assessed_doors(pr.number, &pr.head_sha));
        let facts = Facts {
            pr,
            me,
            files,
            moved_from,
            assessed: assessed.as_deref(),
            sensitive,
        };
        eval::evaluate(rule, &facts)
    }

    /// Reads, on one worker thread, the changed files of each (pull request, head) not cached or being read.
    fn read(&mut self, repo: &crate::github::Repo, mut wanted: Vec<(u32, String)>, tx: &mut Tx) {
        wanted.retain(|key| !key.1.is_empty() && !self.files.contains_key(key));
        if wanted.is_empty() {
            return;
        }
        for key in &wanted {
            self.files.insert(key.clone(), None);
        }
        let (send, reads) = mpsc::channel();
        let repo = repo.clone();
        std::thread::spawn(move || {
            for (n, head) in wanted {
                let files = repo.files_at(n, &head).map(|files| {
                    let changed = files.iter().map(changed).collect();
                    let moved_from = files
                        .iter()
                        .filter_map(|f| f.previous.clone())
                        .collect();
                    (changed, moved_from)
                });
                if send.send((n, head, files)).is_err() {
                    return;
                }
            }
        });
        self.reads.push(reads);
        tx.wake_at(tx.clock() + 0.05);
    }

    /// Files that arrived since the last poll. A failed read is forgotten so the next refresh tries again.
    fn drain_reads(&mut self) -> Vec<(u32, String)> {
        let mut arrived = Vec::new();
        let files = &mut self.files;
        self.reads.retain(|reads| {
            loop {
                match reads.try_recv() {
                    Ok((n, head, Ok(read))) => {
                        files.insert((n, head.clone()), Some(read));
                        arrived.push((n, head));
                    }
                    Ok((n, head, Err(_))) => {
                        files.remove(&(n, head));
                    }
                    Err(mpsc::TryRecvError::Empty) => return true,
                    Err(mpsc::TryRecvError::Disconnected) => return false,
                }
            }
        });
        arrived
    }

    /// Logs one Queued entry per action of `rule` on `target` and queues the run.
    fn fire(
        &mut self,
        ctx: &Ctx,
        rule: &Rule,
        target: Target,
        event: Event,
        matched: Vec<String>,
        connectors: &[Connector],
    ) {
        let Some(repo) = self.repo.as_mut() else {
            return;
        };
        let first = repo
            .ledger
            .log
            .iter()
            .map(|e| e.id)
            .max()
            .map_or(1, |m| m + 1);
        let entries: Vec<u64> = (first..).take(rule.actions.len()).collect();
        for (&id, action) in entries.iter().zip(&rule.actions) {
            repo.ledger.log.push(LogEntry {
                id,
                rule: rule.id.clone(),
                rule_name: rule.name.clone(),
                pr: target.pr,
                head: target.head.clone(),
                event,
                matched: matched.clone(),
                action: describe(action, connectors),
                outcome: Outcome::Queued,
                at: unix_now(),
            });
        }
        self.runs.push(runs::Run {
            repo: repo.name.clone(),
            rule: rule.clone(),
            event,
            target,
            ctx: ctx.clone(),
            entries,
        });
        self.dirty = true;
        self.save();
    }

    /// Sets entry `id`'s outcome in `repo`'s ledger: the loaded one, or the one on disk for a repository no longer
    /// connected.
    fn finish(&mut self, repo: &str, id: u64, outcome: Outcome) {
        let set = |ledger: &mut Ledger| {
            if let Some(e) = ledger.log.iter_mut().find(|e| e.id == id) {
                e.outcome = outcome;
                e.at = unix_now();
            }
        };
        match &mut self.repo {
            Some(r) if r.name == repo => {
                set(&mut r.ledger);
                self.dirty = true;
            }
            _ => {
                if let Some(dir) = self.folder().map(|d| store::repo_dir(&d, repo))
                    && let Ok(mut ledger) = store::try_load_ledger(&dir)
                {
                    set(&mut ledger);
                    let _ = store::save_ledger(&dir, &ledger);
                }
            }
        }
    }
}

/// An action as the run log names it. A connector goes by its name, or by its id once it is gone.
fn describe(action: &Action, connectors: &[Connector]) -> String {
    match action {
        Action::Run { job, .. } => job.name().into(),
        Action::SendFindings { connector } => {
            let name = connectors
                .iter()
                .find(|c| &c.id == connector)
                .map_or(connector, |c| &c.name);
            format!("Send findings to {name}")
        }
        Action::PublishDoor => "Publish door status".into(),
    }
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Fires `rule` on inbox pull request `n` at its head as if it matched, skipping events and evaluation.
#[cfg(test)]
pub fn queue_for_test(s: &mut State, rule: &Rule, n: u32, event: Event) {
    sync(s);
    let ctx = work::context(s).unwrap();
    let pr = s
        .github
        .live
        .as_ref()
        .unwrap()
        .prs
        .iter()
        .find(|p| p.number == n)
        .unwrap();
    let target = Target {
        pr: n,
        head: pr.head_sha.clone(),
    };
    s.automations
        .fire(&ctx, rule, target, event, Vec::new(), &s.connectors.list);
}

/// The changed files known for pull request `n` at `head`, as (path, added, removed).
#[cfg(test)]
pub fn files_for_test(s: &State, n: u32, head: &str) -> Option<Vec<(String, usize, usize)>> {
    let (files, _) = s.automations.files.get(&(n, head.to_owned()))?.as_ref()?;
    Some(
        files
            .iter()
            .map(|f| (f.path.clone(), f.added, f.removed))
            .collect(),
    )
}
