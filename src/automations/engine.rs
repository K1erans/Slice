//! Runs automations for the connected inbox: detects events on each refresh, evaluates rules, queues and runs their
//! actions (at most `MAX_RUNNING` jobs at once), and keeps the ledger and run log.
//!
//! The connected repository's rules and ledger load when its inbox connects. After every inbox list is applied,
//! [`refreshed`] diffs it against the ledger's `seen`, cancels runs on heads that moved, and evaluates each enabled
//! rule whose event happened. A rule needing changed files waits here for one read per head; a rule needing a guide's
//! doors waits in the ledger (`pending`) until doors for that head appear. Only this module writes the ledger.

mod runs;

use super::eval::{self, Facts, Need, Verdict};
use super::store::{self, Ledger, LogEntry, Outcome, Pending};
use super::work::{self, Ctx, Target};
use super::{Action, Changed, Event, Rule};
use crate::jobs::{Store, Trigger};
use crate::state::{PullRequest, State};
use rune::Tx;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{SystemTime, UNIX_EPOCH};

pub use runs::Worker;

/// Automatic jobs running at once across repositories; the rest wait in order.
pub const MAX_RUNNING: usize = 2;

/// Seconds between checks of the job store for doors that waiting rules need.
const DOORS_EVERY: f64 = 2.0;
/// Seconds between looks at running jobs.
const RUNS_EVERY: f64 = 0.5;

#[derive(Default)]
pub struct Runtime {
    rules: store::Rules,
    /// The connected repository's ledger. `None` while no inbox is connected.
    repo: Option<Repo>,
    /// Changed files per (pull request, head). An entry without files is being read.
    files: HashMap<(u32, String), Option<Vec<Changed>>>,
    reads: Vec<mpsc::Receiver<FilesRead>>,
    /// Rules waiting for a head's changed files. In memory only: a read takes moments.
    awaiting: Vec<Pending>,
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
}

/// The changed files of one pull request at one head, or why they couldn't be read.
type FilesRead = (u32, String, Result<Vec<Changed>, String>);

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

    /// Writes the ledger if it changed.
    fn save(&mut self) {
        if let Some(Repo {
            dir: Some(dir),
            ledger,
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
    if let Some(dir) = &repo.dir {
        store::save_rules(dir, &rules)
            .map_err(|e| format!("Couldn't save the automations. {e}"))?;
    }
    rt.rules = rules;
    // A rule turned off or deleted stops waiting.
    let rules = &rt.rules;
    let on = |p: &Pending| rules.rules.iter().any(|r| r.id == p.rule && r.enabled);
    rt.awaiting.retain(on);
    let before = repo.ledger.pending.len();
    repo.ledger.pending.retain(on);
    rt.dirty |= repo.ledger.pending.len() != before;
    rt.save();
    Ok(())
}

/// The connected repository's run log, newest last.
pub fn log(s: &State) -> &[LogEntry] {
    s.automations.repo.as_ref().map_or(&[], |r| &r.ledger.log)
}

/// Rules of the connected repository waiting for a guide's doors, oldest first.
pub fn waiting(s: &State) -> &[Pending] {
    s.automations
        .repo
        .as_ref()
        .map_or(&[], |r| &r.ledger.pending)
}

/// `rule`'s conditions (not its event) against each pull request in the inbox, in inbox order. Files come from the
/// cache `want_files` fills; doors from the job results store.
pub fn preview(s: &State, rule: &Rule) -> Vec<(u32, Verdict)> {
    let Some(live) = s.github.live.as_ref() else {
        return Vec::new();
    };
    let store = work::context(s).ok().and_then(|c| c.store);
    live.prs
        .iter()
        .map(|pr| {
            (
                pr.number,
                s.automations
                    .evaluate(rule, pr, &live.repo.login, store.as_ref()),
            )
        })
        .collect()
}

/// Starts reading the changed files of every pull request in the inbox that isn't cached for its head yet.
pub fn want_files(s: &mut State, tx: &mut Tx) {
    let Some(live) = &s.github.live else { return };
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
    let (updates, finished) = s.automations.runs.poll(&s.automations.worker());
    let changed = !arrived.is_empty() || !updates.is_empty();
    for u in updates {
        s.automations.finish(&u.repo, u.entry, u.outcome);
    }
    let check_doors = finished || now >= s.automations.next_doors;
    if (!arrived.is_empty() || check_doors)
        && let Ok(ctx) = work::context(s)
    {
        let awaiting: Vec<Pending> = s.automations.awaiting.clone();
        for wait in awaiting
            .iter()
            .filter(|w| arrived.contains(&(w.pr, w.head.clone())))
        {
            reconsider(s, &ctx, wait, tx);
        }
        if check_doors {
            for wait in waiting(s).to_vec() {
                reconsider(s, &ctx, &wait, tx);
            }
        }
    }
    let rt = &mut s.automations;
    if check_doors {
        rt.next_doors = now + DOORS_EVERY;
    }
    if rt
        .repo
        .as_ref()
        .is_some_and(|r| !r.ledger.pending.is_empty())
    {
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
    let (Some(live), Ok(ctx)) = (&s.github.live, work::context(s)) else {
        return;
    };
    let prs = live.prs.clone();
    let rt = &mut s.automations;
    let Some(repo) = rt.repo.as_mut() else { return };
    let events = super::events::events(repo.ledger.seen.as_ref(), &prs);
    repo.ledger.seen = Some(super::events::snapshot(repo.ledger.seen.as_ref(), &prs));
    rt.dirty = true;
    let name = repo.name.clone();
    // A wait ends when its head moves or its pull request leaves the inbox. An unknown head keeps it.
    let current = |w: &Pending| {
        prs.iter()
            .any(|p| p.number == w.pr && (p.head_sha == w.head || p.head_sha.is_empty()))
    };
    repo.ledger.pending.retain(current);
    rt.awaiting.retain(current);
    let mut again = Vec::new();
    for pr in prs.iter().filter(|p| !p.head_sha.is_empty()) {
        for run in rt.runs.cancel_moved(&name, pr.number, &pr.head_sha) {
            for &entry in &run.entries {
                rt.finish(
                    &name,
                    entry,
                    Outcome::Cancelled("New commits on the pull request".into()),
                );
            }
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
            consider(s, &ctx, &rule, pr, event, tx);
        }
    }
    for wait in s
        .automations
        .awaiting
        .clone()
        .into_iter()
        .chain(waiting(s).to_vec())
    {
        reconsider(s, &ctx, &wait, tx);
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
    rt.awaiting.clear();
    let Some(name) = name.cloned() else {
        rt.repo = None;
        rt.rules = Default::default();
        return;
    };
    let dir = rt.folder().map(|d| store::repo_dir(&d, &name));
    let (rules, mut ledger) = dir.as_deref().map_or_else(Default::default, |d| {
        (store::load_rules(d), store::load_ledger(d))
    });
    let owned = rt.runs.owned(&name);
    for e in ledger.log.iter_mut() {
        if matches!(e.outcome, Outcome::Queued | Outcome::Running) && !owned.contains(&e.id) {
            e.outcome = Outcome::Cancelled("Slice quit".into());
            e.at = unix_now();
            rt.dirty = true;
        }
    }
    rt.rules = rules;
    rt.repo = Some(Repo { name, dir, ledger });
    rt.save();
}

/// Evaluates a waiting rule again if it still applies to its pull request's head.
fn reconsider(s: &mut State, ctx: &Ctx, wait: &Pending, tx: &mut Tx) {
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
    consider(s, ctx, &rule, &pr, wait.event, tx);
}

/// One enabled rule whose event happened to `pr` at its head: fires on a match unless already fired there, waits for
/// files or doors, or does nothing on a miss.
fn consider(s: &mut State, ctx: &Ctx, rule: &Rule, pr: &PullRequest, event: Event, tx: &mut Tx) {
    let Some(live) = &s.github.live else { return };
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
    let verdict = rt.evaluate(rule, pr, &live.repo.login, ctx.store.as_ref());
    let same = |w: &Pending| w.rule == rule.id && w.pr == pr.number && w.head == head;
    let wait = Pending {
        rule: rule.id.clone(),
        pr: pr.number,
        head: head.clone(),
        event,
        since: unix_now(),
    };
    rt.awaiting.retain(|w| !same(w));
    let repo = rt.repo.as_mut().unwrap();
    let pending = &mut repo.ledger.pending;
    match (&verdict, pending.iter().position(same)) {
        (Verdict::Waiting(Need::Doors), Some(_)) => return,
        (Verdict::Waiting(Need::Doors), None) => {
            pending.push(wait);
            rt.dirty = true;
            return;
        }
        (_, Some(i)) => {
            pending.remove(i);
            rt.dirty = true;
        }
        (_, None) => {}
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
            );
        }
        Verdict::Waiting(Need::Files) => {
            rt.awaiting.push(wait);
            rt.read(&live.repo, vec![(pr.number, head)], tx);
        }
        Verdict::Miss(_) | Verdict::Waiting(Need::Doors) => {}
    }
}

impl Runtime {
    fn evaluate(&self, rule: &Rule, pr: &PullRequest, me: &str, store: Option<&Store>) -> Verdict {
        let files = self
            .files
            .get(&(pr.number, pr.head_sha.clone()))
            .and_then(|f| f.as_deref());
        let assessed = store.and_then(|st| st.assessed_doors(pr.number, &pr.head_sha));
        let facts = Facts {
            pr,
            me,
            files,
            assessed: assessed.as_deref(),
            sensitive: &self.rules.sensitive,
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
                    files
                        .iter()
                        .map(|f| Changed {
                            path: f.path.clone(),
                            added: f.additions(),
                            removed: f.deletions(),
                        })
                        .collect()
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
    fn fire(&mut self, ctx: &Ctx, rule: &Rule, target: Target, event: Event, matched: Vec<String>) {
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
                action: describe(action),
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
                if let Some(dir) = self.folder().map(|d| store::repo_dir(&d, repo)) {
                    let mut ledger = store::load_ledger(&dir);
                    set(&mut ledger);
                    let _ = store::save_ledger(&dir, &ledger);
                }
            }
        }
    }
}

fn describe(action: &Action) -> String {
    match action {
        Action::Run { job, .. } => job.name().into(),
        Action::SendFindings { connector } => format!("Send findings to {connector}"),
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
    s.automations.fire(&ctx, rule, target, event, Vec::new());
}
