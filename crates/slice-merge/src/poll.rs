//! AM-22 to AM-27: the poll-evaluate-act loop.
//!
//! Each pass lists the App's installations and their repositories, reads each repository that isn't archived
//! ([`Reader::repo`], all conditional), and judges each open pull request again only when its evaluation key changed:
//! its snapshot (with Jev's results), the rules file, the review settings file, or the repository's pause state.
//! Unchanged pull requests cost nothing but 304s.
//!
//! Judging a pull request: [`decide`] -> post or update the `Slice merge` check run -> log the verdict when it changed
//! -> when an automatic rule makes it Ready, read the pause file again, read the pull request again ([`read::recheck`])
//! and judge it again, and merge with the head pinned only while the same rule makes it Ready at the same head and
//! base; when it's behind and an automatic zero-approval rule waits on that, update the branch once per head. Once GitHub confirms a merge, one comment on the pull request says which rule merged it and
//! every condition it met. A refused merge is shown on the check run and sent again after 10 minutes, or sooner once
//! the key (the base commit included) changes; the log records it once while GitHub's message stays the same. Every
//! check run carries the App's report for Slice (Jev's results and when the App first saw the head, kept in the
//! state folder across restarts). A pass that fails to write keeps no key, so the next pass tries again.
//!
//! An installation GitHub rate-limits is left alone until the limit lifts: its repositories aren't listed or read,
//! each pass records "GitHub's rate limit: waiting until <time> UTC", and the log gets one error per episode.
//! After every full pass the poller records when it finished and its last error ([`status::record_poll`]).
//!
//! [`Poller::run`] polls everything every interval, and a repository early when a webhook delivery or a finished Jev
//! score sends a [`Wake`] for it. Wakes never put off the next full pass, and wake-driven polls of one repository are
//! at least [`WAKE_GAP`] apart: wakes in between wait and are polled together.
//!
//! A merge moves the base branch, which cancels the merges after it in the same pass. That repository is polled again
//! [`WAKE_GAP`] later, and up to [`UNKNOWN_RETRIES`] times more while GitHub works out whether they can still merge.

use crate::Wake;
use crate::act::{self, Merge, Situation, method_name};
use crate::auth::{AppKey, Apps};
use crate::config::{self, Config};
use crate::github::{self, Auth, Github, Token};
use crate::jev::{JevJob, JevServer};
use crate::read::{self, FilePatch, OwnCheck, PrRead, Reader};
use crate::state::{self, EVERY_REPO, Entry, Event, HeadsSeen, Pauser};
use crate::status::{self, PollRecord};
use crate::webhook::{self, Listener};
use slice_core::rules::app_report::AppReport;
use slice_core::rules::{
    Applies, Condition, Decision, Id, JevResult, JevState, Mergeable, Mode, ReviewDecision,
    RuleRef, RulesFile, SettingsFile, Snapshot, Verdict, decide, evaluate,
};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

#[cfg(test)]
mod tests;

/// What one pass did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PollStats {
    /// Repositories read.
    pub repos: usize,
    /// Pull requests whose verdict was worked out again (their snapshot, the rules, the review settings or the pause
    /// state changed).
    pub evaluations: usize,
    /// Merge requests sent.
    pub merges: usize,
    /// What went wrong, one line each.
    pub errors: Vec<String>,
}

/// Who a repository's check runs name as pausing it when the pause file can't be read (which counts as paused).
const UNREADABLE_PAUSE: &str = "an unreadable pause file";
/// The least time between two wake-driven polls of one repository (or two wake-driven full passes).
const WAKE_GAP: Duration = Duration::from_secs(2);
/// How many more early polls a cancelled merge gets while GitHub is still checking whether it can merge.
const UNKNOWN_RETRIES: usize = 3;
/// How long a merge GitHub refused waits before it is sent again with nothing changed.
const RETRY_REFUSED: Duration = Duration::from_secs(10 * 60);
/// What Jev's results say on a pull request from a fork.
const JEV_FORK: &str = "Jev doesn't score pull requests from forks";
/// What Jev's results say when the pull request changes more files than GitHub lists.
const TOO_MANY_FILES: &str = "more changed files than GitHub lists";

/// The App's running state.
pub struct Poller {
    config: Config,
    github: Arc<Github>,
    apps: Apps,
    bot_login: String,
    reader: Reader,
    jev: JevServer,
    wake: Receiver<Wake>,
    /// Keeps the channel open when neither Jev nor a listener holds a sender, so waiting times out instead of failing.
    _sender: Sender<Wake>,
    _listener: Option<Listener>,
    /// Between full passes.
    interval: Duration,
    /// When the next full pass is due, whatever wakes arrive.
    next_full: Instant,
    /// Repositories woken and not polled yet ([`EVERY_REPO`]: a full pass was asked for).
    woken: BTreeSet<String>,
    /// Repositories (or [`EVERY_REPO`]) polled on a wake, or polled with a merge that cancelled others, less than
    /// [`WAKE_GAP`] ago -> when.
    polled: HashMap<String, Instant>,
    /// Repositories polled again early because a merge cancelled others.
    cancelled: HashMap<String, Cancelled>,
    /// `owner/name` -> installation, from the last full pass; archived repositories are in `archived` instead.
    installations: HashMap<String, u64>,
    /// `owner/name` -> installation of each archived repository. GitHub makes them read-only, so they aren't polled
    /// and wakes for them are dropped until a full pass lists them unarchived.
    archived: HashMap<String, u64>,
    /// (`owner/name`, number) -> what was last judged and done.
    prs: HashMap<(String, u64), Seen>,
    /// Where the last pass failed (a repository, or [`EVERY_REPO`]) -> the error text, logged once per change.
    errors: HashMap<String, String>,
    /// Installations GitHub rate-limited -> when the limit lifts, Unix seconds.
    limited: HashMap<u64, i64>,
    /// When the App first saw each open pull request's head.
    heads: HeadsSeen,
    /// (`owner/name`, base branch) where branch protection has been seen requiring the App's own `Slice merge` check
    /// run, so a new pull request on that branch doesn't wait a poll showing "Blocked" before the check exists.
    own_required: HashSet<(String, String)>,
}

/// The merges in one repository that an earlier merge cancelled.
#[derive(Default)]
struct Cancelled {
    prs: BTreeSet<u64>,
    /// Early polls left after the one already asked for.
    retries: usize,
}

/// How a merge the App set out to make ended, when that decides whether to poll the repository again early.
enum Tried {
    Merged,
    /// The pull request, read again right before the merge, wasn't Ready any more.
    Cancelled,
    /// The App just completed its own required `Slice merge` check run while GitHub still reported `Blocked`;
    /// poll again soon so GitHub's updated mergeability takes effect (or, if another protection blocks it, shows up).
    Recheck,
}

/// What the poller remembers about one open pull request.
#[derive(Default)]
struct Seen {
    /// The last evaluation that finished, everything it set out to do done. `None`: judge it on the next pass.
    key: Option<Key>,
    /// The last verdict logged.
    verdict: Option<Event>,
    /// The head a branch update was asked for.
    updated: Option<String>,
    /// The last error logged for it.
    error: Option<String>,
    /// The head and text of the last merge or branch update failure logged; `None` once one gets through.
    failed: Option<(String, String)>,
    /// The head and GitHub's message of the last refused merge logged; `None` once a merge gets through.
    refused: Option<(String, String)>,
    /// When a refused merge may be sent again though nothing changed.
    retry: Option<Instant>,
    /// It was read again before a merge in this pass ([`read::recheck`]).
    rechecked: bool,
}

/// Everything a verdict and its actions depend on: equal keys, nothing to do.
#[derive(Clone, Debug, PartialEq)]
struct Key {
    snapshot: Snapshot,
    /// The base commit: once the base branch moves on, a refused merge may go through.
    base_sha: String,
    rules: RulesFile,
    settings: SettingsFile,
    /// Who paused the repository; `Err` when the pause file can't be read.
    pause: Result<Option<Pauser>, String>,
}

impl Poller {
    /// Loads the key, asks GitHub who the App is, and starts the Jev worker and the webhook listener when configured.
    pub fn new(config: Config) -> Result<Poller, String> {
        let key = AppKey::load(&config.key_path)?;
        let github = Arc::new(Github::new(&config.api_url));
        let apps = Apps::new(config.app_id, key, github.clone());
        let info = apps.info(crate::now()).map_err(|e| {
            format!(
                "GitHub didn't accept App {} with the key in {} ({e}). Check app_id and key_path in the config, and \
                 that {} can be reached.",
                config.app_id,
                config.key_path.display(),
                config.api_url
            )
        })?;
        let (sender, wake) = channel();
        let listener = match &config.webhook {
            None => None,
            Some(hook) => {
                let secret = read_secret(&hook.secret_path)?;
                let listener = webhook::listen(&hook.listen, secret, sender.clone())
                    .map_err(|e| format!("Can't listen for webhooks on {}: {e}", hook.listen))?;
                Some(listener)
            }
        };
        let jev = JevServer::start(&config, github.clone(), sender.clone());
        eprintln!(
            "slice-merge: running as {}, polling every {} s{}",
            info.bot_login,
            config.interval_secs,
            listener
                .as_ref()
                .map(|l| format!(", webhooks on {}", l.local_addr()))
                .unwrap_or_default()
        );
        Ok(Poller {
            interval: Duration::from_secs(config.interval_secs),
            next_full: Instant::now(),
            woken: BTreeSet::new(),
            polled: HashMap::new(),
            cancelled: HashMap::new(),
            github,
            apps,
            bot_login: info.bot_login,
            reader: Reader::new(),
            jev,
            wake,
            _sender: sender,
            _listener: listener,
            installations: HashMap::new(),
            archived: HashMap::new(),
            prs: HashMap::new(),
            errors: HashMap::new(),
            limited: HashMap::new(),
            heads: HeadsSeen::load(&config.state_dir),
            own_required: HashSet::new(),
            config,
        })
    }

    /// One pass over every installed repository that isn't archived, or only `only` (`owner/name`).
    pub fn poll_once(&mut self, only: Option<&str>) -> PollStats {
        let now = crate::now();
        let mut stats = PollStats::default();
        let known = only.and_then(|r| self.installations.get(r).map(|&i| (r.to_string(), i)));
        if only.is_none() {
            self.next_full = Instant::now() + self.interval;
            self.woken.clear();
        }
        let targets = match known {
            Some(target) => vec![target],
            None => {
                self.list_repos(now, &mut stats);
                let mut all: Vec<(String, u64)> = self
                    .installations
                    .iter()
                    .filter(|(r, _)| only.is_none_or(|o| o == r.as_str()))
                    .map(|(r, &i)| (r.clone(), i))
                    .collect();
                all.sort();
                all
            }
        };
        for (repo, installation) in targets {
            stats.repos += 1;
            self.poll_repo(&repo, installation, now, &mut stats);
        }
        // Only a full pass speaks for the App: a webhook's poll of one repository mustn't hide a failing full pass.
        if only.is_none() {
            let record = PollRecord {
                at: crate::now(),
                error: last_error(&stats),
            };
            // Best effort: a status that can't be written doesn't stop the polling.
            let _ = status::record_poll(&self.config.state_dir, &record);
        }
        stats
    }

    /// When `installation`'s rate limit lifts, while it holds at `now`.
    fn waiting(&mut self, installation: u64, now: i64) -> Option<i64> {
        self.limited.retain(|_, until| *until > now);
        self.limited.get(&installation).copied()
    }

    /// Polls forever: everything every interval, and woken repositories in between.
    pub fn run(mut self) -> ! {
        loop {
            self.step();
        }
    }

    /// Waits for the next poll that is due and runs it: the full pass once the interval is up, else the repositories
    /// woken (every repository on [`Wake::All`] or a repository whose installation isn't known yet) once
    /// [`WAKE_GAP`] has passed since [`Poller::polled`] says they were polled. Wakes that arrive meanwhile are polled
    /// together.
    fn step(&mut self) -> PollStats {
        loop {
            let now = Instant::now();
            if now >= self.next_full {
                return self.poll_once(None);
            }
            self.polled
                .retain(|_, at| now.duration_since(*at) < WAKE_GAP);
            let due: Vec<String> = self
                .woken
                .iter()
                .filter(|r| !self.polled.contains_key(*r))
                .cloned()
                .collect();
            if due.iter().any(|r| r == EVERY_REPO) {
                self.polled.insert(EVERY_REPO.to_string(), now);
                return self.poll_once(None);
            }
            if !due.is_empty() {
                let mut stats = PollStats::default();
                for repo in due {
                    self.woken.remove(&repo);
                    self.polled.insert(repo.clone(), now);
                    let one = self.poll_once(Some(&repo));
                    stats.repos += one.repos;
                    stats.evaluations += one.evaluations;
                    stats.merges += one.merges;
                    stats.errors.extend(one.errors);
                }
                return stats;
            }
            let until = self
                .woken
                .iter()
                .filter_map(|r| self.polled.get(r))
                .map(|at| *at + WAKE_GAP)
                .fold(self.next_full, Instant::min);
            // A timeout just means something is due; the channel can't close while `_sender` lives.
            if let Ok(first) = self.wake.recv_timeout(until.saturating_duration_since(now)) {
                for wake in std::iter::once(first).chain(self.wake.try_iter()) {
                    let repo = match wake {
                        Wake::Repo(r) if self.installations.contains_key(&r) => r,
                        Wake::Repo(r) if self.archived.contains_key(&r) => continue,
                        Wake::Repo(_) | Wake::All => EVERY_REPO.to_string(),
                    };
                    self.woken.insert(repo);
                }
            }
        }
    }

    /// Lists every installation's repositories into `self.installations` and `self.archived`, forgetting what is
    /// remembered about repositories no longer installed or archived since. An installation that can't be listed
    /// keeps the repositories it had, and when the App first saw heads is forgotten only after a pass that listed
    /// every installation.
    fn list_repos(&mut self, now: i64, stats: &mut PollStats) {
        let installations = match self.apps.installations(now) {
            Ok(i) => i,
            Err(e @ github::Error::RateLimited { .. }) => {
                return self.failed(EVERY_REPO, e.to_string(), stats);
            }
            Err(e) => {
                let message = format!("Can't list the App's installations: {e}");
                self.failed(EVERY_REPO, message, stats);
                return;
            }
        };
        let mut listed = HashMap::new();
        let mut archived = HashMap::new();
        let mut trouble = vec![];
        let mut every_listed = true;
        for installation in &installations {
            let repos = match self.waiting(installation.id, now) {
                Some(until) => Err(github::Error::RateLimited { until }),
                None => self.apps.repos(installation.id, now),
            };
            match repos {
                Ok(repos) => {
                    for repo in repos {
                        let to = match repo.archived {
                            true => &mut archived,
                            false => &mut listed,
                        };
                        to.insert(repo.full_name, installation.id);
                    }
                }
                Err(e) => {
                    every_listed = false;
                    let known = self.installations.values().any(|i| *i == installation.id);
                    if let github::Error::RateLimited { until } = e {
                        // Its repositories say so when polled; until then they keep what they had.
                        self.limited.insert(installation.id, until);
                    }
                    // A rate limit with no repository known yet (after a start) would otherwise leave the poll
                    // looking healthy while it reads nothing.
                    if !matches!(e, github::Error::RateLimited { .. }) || !known {
                        trouble.push(format!(
                            "Can't list the repositories of the installation on {}: {e}",
                            installation.account
                        ));
                    }
                    for (from, to) in [
                        (&self.installations, &mut listed),
                        (&self.archived, &mut archived),
                    ] {
                        to.extend(
                            from.iter()
                                .filter(|(_, i)| **i == installation.id)
                                .map(|(r, i)| (r.clone(), *i)),
                        );
                    }
                }
            }
        }
        match trouble.is_empty() {
            true => self.recovered(EVERY_REPO),
            false => self.failed(EVERY_REPO, trouble.join("; "), stats),
        }
        self.prs.retain(|(r, _), _| listed.contains_key(r));
        // The heads file outlives a restart, `self.installations` doesn't: an installation that can't be listed
        // just after one would take its repositories' records with it.
        if every_listed {
            // An archived repository's heads can't move, so its records still hold once it's unarchived.
            self.heads
                .retain(|r, _| listed.contains_key(r) || archived.contains_key(r));
        }
        self.errors
            .retain(|r, _| r == EVERY_REPO || r == HEADS_PLACE || listed.contains_key(r));
        self.own_required.retain(|(r, _)| listed.contains_key(r));
        self.installations = listed;
        self.archived = archived;
    }

    fn poll_repo(&mut self, repo: &str, installation: u64, now: i64, stats: &mut PollStats) {
        let before = self.cancelled.remove(repo).unwrap_or_default();
        if let Some(until) = self.waiting(installation, now) {
            // Already logged by the repository that hit the limit: one error per episode.
            stats
                .errors
                .push(github::Error::RateLimited { until }.to_string());
            return;
        }
        let read = self.apps.token(installation, now).and_then(|token| {
            let read = self
                .reader
                .repo(&self.github, &token, repo, &self.bot_login, now);
            // A pull request that hit the limit is only one of `read.errors`: ask the client.
            if let Some(until) = self.github.limited(Auth::Token(&token)) {
                return Err(github::Error::RateLimited { until });
            }
            Ok((token, read?))
        });
        let (token, read) = match read {
            Ok(r) => r,
            Err(e @ github::Error::RateLimited { until }) => {
                self.limited.insert(installation, until);
                return self.failed(repo, e.to_string(), stats);
            }
            Err(e) => return self.failed(repo, format!("Can't read {repo}: {e}"), stats),
        };
        if read.errors.is_empty() {
            self.recovered(repo);
        } else {
            let lines: Vec<&str> = read.errors.iter().map(|(_, e)| e.as_str()).collect();
            self.failed(repo, lines.join("\n"), stats);
        }
        let pause = state::read_pause(&self.config.state_dir).map(|p| p.for_repo(repo).cloned());
        // Forget only pull requests that left the open list: one that couldn't be read this pass keeps its memory.
        self.prs.retain(|(r, n), _| {
            r != repo
                || read.prs.iter().any(|p| p.number == *n)
                || read.errors.iter().any(|(e, _)| e == n)
        });
        self.heads.retain(|r, n| {
            r != repo
                || read.prs.iter().any(|p| p.number == n)
                || read.errors.iter().any(|(e, _)| *e == n)
        });
        let files = (&read.rules, &read.settings);
        let mut merged = false;
        let mut recheck = false;
        let mut cancelled = BTreeSet::new();
        for mut pr in read.prs {
            // GitHub's time can predate the head's arrival on this pull request (a fast-forward onto a commit pushed
            // elsewhere first); the App's own first sighting can't. That sighting is the clock now, after the read,
            // never the pass's start: a head that arrived during the pass would otherwise count a bot comment edited
            // before it arrived.
            let seen = self
                .heads
                .see(repo, pr.number, &pr.snapshot.head, crate::now());
            pr.snapshot.head_since = pr.snapshot.head_since.max(Some(seen));
            let base_key = (repo.to_string(), pr.snapshot.base.clone());
            if pr.own_check.is_some() {
                if pr.own_check_required {
                    self.own_required.insert(base_key.clone());
                } else {
                    self.own_required.remove(&base_key);
                }
            } else if pr.own_check_required {
                self.own_required.insert(base_key.clone());
            }
            let own_required =
                pr.own_check_required || (pr.own_check.is_none() && self.own_required.contains(&base_key));
            let number = pr.number;
            let unknown = pr.snapshot.mergeable == Mergeable::Unknown;
            let again = before.prs.contains(&number);
            match self.judge(repo, &token, files, &pause, pr, seen, own_required, stats) {
                Some(Tried::Merged) => merged = true,
                Some(Tried::Recheck) => {
                    recheck = true;
                    cancelled.insert(number);
                }
                Some(Tried::Cancelled) if merged || again => {
                    cancelled.insert(number);
                }
                None if unknown && again => {
                    cancelled.insert(number);
                }
                _ => {}
            }
        }
        let retries = match merged || recheck {
            true => Some(UNKNOWN_RETRIES),
            false => before.retries.checked_sub(1),
        };
        if let Some(retries) = retries
            && !cancelled.is_empty()
            && matches!(pause, Ok(None))
        {
            self.woken.insert(repo.to_string());
            self.polled.insert(repo.to_string(), Instant::now());
            let prs = cancelled;
            self.cancelled
                .insert(repo.to_string(), Cancelled { prs, retries });
        }
        if let Err(e) = self.heads.save(&self.config.state_dir) {
            let mut last = self.errors.remove(HEADS_PLACE);
            record(self, &mut last, (EVERY_REPO, None, None), e, stats);
            self.errors
                .extend(last.map(|m| (HEADS_PLACE.to_string(), m)));
        }
    }

    /// Judges one pull request again if its key changed or a refused merge is due again, and acts on the verdict.
    /// `seen` is when the App first saw its head.
    #[allow(clippy::too_many_arguments)]
    fn judge(
        &mut self,
        repo: &str,
        token: &Token,
        (rules, settings): (&RulesFile, &SettingsFile),
        pause: &Result<Option<Pauser>, String>,
        pr: PrRead,
        seen_at: i64,
        own_required: bool,
        stats: &mut PollStats,
    ) -> Option<Tried> {
        let PrRead {
            number,
            mut snapshot,
            patches,
            own_check,
            own_check_required: _,
            base_sha,
            merge_base,
        } = pr;
        let job = (patches.as_slice(), merge_base.as_str());
        snapshot.jev = self.jev_results(repo, token, rules, settings, &snapshot, job);
        let report = AppReport {
            head: snapshot.head.clone(),
            head_seen: Some(seen_at),
            jev: snapshot.jev.clone(),
        };
        let key = Key {
            snapshot,
            base_sha,
            rules: rules.clone(),
            settings: settings.clone(),
            pause: pause.clone(),
        };
        let id = (repo.to_string(), number);
        let mut seen = self.prs.remove(&id).unwrap_or_default();
        let retry_due = seen.retry.is_some_and(|at| Instant::now() >= at);
        let mut tried = None;
        if seen.key.as_ref() != Some(&key) || retry_due {
            stats.evaluations += 1;
            seen.retry = None;
            let mut pr = Judging {
                poller: self,
                repo,
                token,
                number,
                own_check,
                own_required,
                report: &report,
                seen: &mut seen,
                tried: &mut tried,
                stats,
            };
            if pr.act(&key) {
                seen.key = Some(key);
            } else {
                seen.key = None;
            }
            if std::mem::take(&mut seen.rechecked) {
                self.reader.forget(repo, number);
            }
        }
        self.prs.insert(id, seen);
        tried
    }

    /// Jev's results for the statements of every shared rule that applies and asks Jev; none when no rule asks.
    /// Files the review settings skip are left out. `patches` are the head's changed files and `base` the commit
    /// their diff starts from. Jev isn't asked about a pull request from a fork, which no rule can merge: each
    /// statement is Unavailable. Nor is it asked while the changed files aren't all known: each statement is Pending,
    /// or Unreadable when there are more than GitHub lists.
    fn jev_results(
        &self,
        repo: &str,
        token: &Token,
        rules: &RulesFile,
        settings: &SettingsFile,
        snap: &Snapshot,
        (patches, base): (&[FilePatch], &str),
    ) -> Vec<JevResult> {
        let RulesFile::Rules(rules) = rules else {
            return vec![];
        };
        let settings = settings.in_force();
        let mut statements: Vec<String> = vec![];
        for rule in &rules.rules {
            if !matches!(
                evaluate(rule, snap, &rules.trusted, settings),
                Applies::Yes(_)
            ) {
                continue;
            }
            for condition in &rule.conditions {
                if let Condition::Jev(list) = condition {
                    for s in list {
                        if !statements.contains(&s.statement) {
                            statements.push(s.statement.clone());
                        }
                    }
                }
            }
        }
        if statements.is_empty() {
            return vec![];
        }
        if snap.fork || snap.files.is_none() {
            let state = match snap.too_many_files {
                _ if snap.fork => JevState::Unavailable(JEV_FORK.into()),
                true => JevState::Unreadable(TOO_MANY_FILES.into()),
                false => JevState::Pending,
            };
            return statements
                .into_iter()
                .map(|statement| JevResult {
                    statement,
                    state: state.clone(),
                })
                .collect();
        }
        self.jev.results(&JevJob {
            repo,
            head: &snap.head,
            base,
            token,
            statements: &statements,
            patches,
            settings,
        })
    }

    /// Why `repo` can't be merged into (or, `updating`, have a branch brought up to date) right now, reading the
    /// pause file again: who paused it, or why the file can't be read. A pause that keeps updating branches holds
    /// back merges only.
    fn paused_now(&self, repo: &str, updating: bool) -> Option<String> {
        match state::read_pause(&self.config.state_dir) {
            Ok(p) => p
                .for_repo(repo)
                .filter(|p| !(updating && p.keep_updating_branches))
                .map(|p| format!("paused by {}", p.by)),
            Err(e) => Some(e),
        }
    }

    /// Records a failure at `place` (a repository, or [`EVERY_REPO`]), logged once per change of its text.
    fn failed(&mut self, place: &str, message: String, stats: &mut PollStats) {
        let mut last = self.errors.remove(place);
        record(self, &mut last, (place, None, None), message, stats);
        self.errors.extend(last.map(|m| (place.to_string(), m)));
    }

    fn recovered(&mut self, place: &str) {
        self.errors.remove(place);
    }

    fn log(&self, repo: &str, pr: Option<u64>, head: Option<&str>, event: Event) {
        let entry = Entry {
            at: crate::now(),
            repo: repo.to_string(),
            pr,
            head: head.map(str::to_string),
            event,
        };
        if let Err(e) = state::append(&self.config.state_dir, &entry) {
            eprintln!("slice-merge: {e}");
        }
    }
}

/// One pull request being judged.
struct Judging<'a> {
    poller: &'a Poller,
    repo: &'a str,
    token: &'a Token,
    number: u64,
    /// The App's run on the head as it stands, updated by each post in this pass.
    own_check: Option<OwnCheck>,
    /// Whether branch protection requires the App's own `Slice merge` check run on this pull request.
    own_required: bool,
    /// What every check run posted for this head tells Slice.
    report: &'a AppReport,
    seen: &'a mut Seen,
    tried: &'a mut Option<Tried>,
    stats: &'a mut PollStats,
}

impl Judging<'_> {
    /// Decides, posts the check run, logs, and merges or updates the branch. False when something failed or was
    /// cancelled, so the next pass judges it again.
    fn act(&mut self, key: &Key) -> bool {
        let snap = &key.snapshot;
        // When GitHub requires `Slice merge` itself and it hasn't passed yet, GitHub reports `Blocked` until the App
        // posts a passing conclusion: judge without that self-block first so a Ready or Waiting PR doesn't show
        // "Blocked: GitHub's branch protection isn't satisfied" for a poll, then confirm GitHub's real mergeability.
        let own_blocks = self.own_required
            && !own_passing(self.own_check.as_ref())
            && snap.mergeable == Mergeable::Blocked
            && !matches!(
                snap.review_decision,
                Some(ReviewDecision::ReviewRequired | ReviewDecision::ChangesRequested)
            );
        let decision = if own_blocks {
            let mut clean = snap.clone();
            clean.mergeable = Mergeable::Clean;
            decide(&key.rules, &key.settings, &[], &clean)
        } else {
            decide(&key.rules, &key.settings, &[], snap)
        };
        let missing = key.rules == RulesFile::Missing;
        let pauser = match &key.pause {
            Ok(p) => p.clone(),
            Err(_) => Some(Pauser {
                by: UNREADABLE_PAUSE.into(),
                at: crate::now(),
                keep_updating_branches: false,
            }),
        };
        let situation = Situation {
            decision: &decision,
            missing_rules: missing,
            paused: pauser.as_ref(),
            refused: None,
            report: Some(self.report),
        };
        if !self.post(&snap.head, &situation) {
            return false;
        }
        // When `own_blocks` assumed GitHub's `Blocked` was only our own check, wait to log Ready until recheck or the
        // early repoll confirms GitHub really unblocked (another protection may still block it).
        let defer_log = own_blocks
            && decision
                .shared
                .as_ref()
                .is_some_and(|o| o.verdict == Verdict::Ready);
        if !defer_log {
            self.log_verdict(&snap.head, &decision);
        }
        // A pause holds back every merge, and branch updates too unless it keeps updating them.
        let merging = match &pauser {
            None => true,
            Some(p) if p.keep_updating_branches => false,
            Some(_) => return true,
        };
        if missing {
            return true;
        }
        let Some(outcome) = &decision.shared else {
            return true;
        };
        match &outcome.rule {
            Some(rule)
                if merging && rule.mode == Mode::Automatic && outcome.verdict == Verdict::Ready =>
            {
                let merged = self.merge(key, rule, own_blocks);
                if defer_log && merged {
                    self.log_verdict(&snap.head, &decision);
                }
                merged
            }
            Some(_) if own_blocks && outcome.verdict == Verdict::Ready => {
                // Ask me: we completed `Slice merge`; poll again soon so GitHub confirms Clean or shows another block.
                *self.tried = Some(Tried::Recheck);
                false
            }
            _ if own_blocks && matches!(outcome.verdict, Verdict::Blocked(_)) => {
                // We completed `Slice merge` as neutral; re-judge on the next poll once GitHub reflects it.
                false
            }
            // Only when being behind is all that stands in the way: never for a pull request someone has to act on.
            _ if snap.mergeable == Mergeable::Behind
                && matches!(&outcome.verdict, Verdict::Waiting(reasons)
                    if !reasons.is_empty() && reasons.iter().all(|r| r.id == Id::Mergeable))
                && self.seen.updated.as_deref() != Some(snap.head.as_str()) =>
            {
                self.update_branch(&snap.head)
            }
            _ => true,
        }
    }

    /// Posts or updates the check run. False when GitHub didn't take it.
    fn post(&mut self, head: &str, situation: &Situation) -> bool {
        let out = act::output(situation);
        let p = self.poller;
        match act::post_check(
            &p.github,
            self.token,
            self.repo,
            head,
            self.own_check.as_ref(),
            &out,
        ) {
            Ok(run) => {
                self.own_check = Some(run);
                self.seen.error = None;
                true
            }
            Err(e) => {
                let message = format!(
                    "Can't post the check run on {}#{}: {e}",
                    self.repo, self.number
                );
                self.error(head, message);
                false
            }
        }
    }

    /// Logs the verdict when it differs from the last one logged.
    fn log_verdict(&mut self, head: &str, decision: &Decision) {
        let event = match &decision.shared {
            None => Event::Verdict {
                verdict: "none".into(),
                rule: None,
                reasons: vec![],
            },
            Some(outcome) => Event::Verdict {
                verdict: match (&outcome.verdict, &outcome.rule) {
                    (_, None) => "error",
                    (Verdict::Ready, _) => "ready",
                    (Verdict::Waiting(_), _) => "waiting",
                    (Verdict::Blocked(_), _) => "blocked",
                }
                .into(),
                rule: outcome.rule.as_ref().map(|r| r.name.clone()),
                reasons: outcome
                    .verdict
                    .reasons()
                    .iter()
                    .map(|r| r.text.clone())
                    .collect(),
            },
        };
        if self.seen.verdict.as_ref() != Some(&event) {
            self.poller
                .log(self.repo, Some(self.number), Some(head), event.clone());
            self.seen.verdict = Some(event);
        }
    }

    /// Merges under `rule` with the head pinned, unless the repository was paused since the verdict, or the pull
    /// request, read and judged again with `key`'s rules and settings ([`read::recheck`]), moved or isn't Ready under
    /// `rule` any more. Once GitHub confirms the merge, comments on the pull request why. False when cancelled or
    /// failed, so the next pass judges it again.
    fn merge(&mut self, key: &Key, rule: &RuleRef, own_blocks: bool) -> bool {
        let p = self.poller;
        let (repo, number, head) = (self.repo, self.number, key.snapshot.head.as_str());
        let method = rule.merge_method;
        let method_name = method_name(method);
        let log = |outcome: &str, message: String, met: Vec<String>| {
            p.log(
                repo,
                Some(number),
                Some(head),
                Event::Merge {
                    method: method_name.into(),
                    outcome: outcome.into(),
                    message,
                    met,
                },
            )
        };
        let cancel = |why: String| {
            eprintln!("slice-merge: didn't merge {repo}#{number}: {why}");
            log("cancelled", why, vec![]);
            false
        };
        if let Some(why) = p.paused_now(repo, false) {
            return cancel(why);
        }
        self.seen.rechecked = true;
        let again = read::recheck(
            &p.github,
            self.token,
            repo,
            &p.bot_login,
            number,
            &key.snapshot,
            &key.base_sha,
        );
        let decision = match again {
            Ok(Ok(pr)) => self.judge_again(key, pr),
            Ok(Err(why)) => {
                *self.tried = Some(Tried::Cancelled);
                return cancel(why);
            }
            Err(e) => {
                let message = format!("Can't read {repo}#{number} again before merging it: {e}");
                if self.action_failed(head, message) {
                    log("failed", e.to_string(), vec![]);
                }
                return false;
            }
        };
        if let Some(why) = not_ready(&decision, rule) {
            // Right after completing our own required `Slice merge` check, GitHub may still be recomputing
            // `mergeable_state`: recheck soon without logging a spurious cancellation.
            if own_blocks
                && decision.shared.as_ref().is_some_and(|o| {
                    let reasons = o.verdict.reasons();
                    !reasons.is_empty() && reasons.iter().all(|r| r.id == Id::Mergeable)
                })
            {
                *self.tried = Some(Tried::Recheck);
                return false;
            }
            *self.tried = Some(Tried::Cancelled);
            return cancel(why);
        }
        let met: Vec<String> = decision
            .shared
            .iter()
            .flat_map(|o| &o.met)
            .map(|m| m.text.clone())
            .collect();
        self.stats.merges += 1;
        let merged = act::merge(&p.github, self.token, repo, number, head, method);
        if merged.is_ok() {
            self.seen.failed = None;
        }
        if !matches!(merged, Ok(Merge::Refused(_))) {
            self.seen.refused = None;
        }
        match merged {
            Ok(Merge::Merged) => {
                *self.tried = Some(Tried::Merged);
                eprintln!("slice-merge: merged {repo}#{number} at {head} ({method_name})");
                let body = act::merge_comment(&rule.name, method, head, &met);
                log("merged", String::new(), met);
                // Once: the key is kept even when GitHub won't take the comment, and a merged pull request leaves the
                // open list, so it is never judged again.
                if let Err(e) = act::comment(&p.github, self.token, repo, number, &body) {
                    let message = format!("Merged {repo}#{number} but can't comment on it: {e}");
                    let at = (repo, Some(number), Some(head));
                    record(p, &mut None, at, message, self.stats);
                }
                true
            }
            Ok(Merge::HeadMoved(message)) => {
                eprintln!("slice-merge: {repo}#{number} moved past {head} during the merge");
                log("head_moved", message, vec![]);
                true
            }
            Ok(Merge::Refused(message)) => {
                // Logged once while GitHub keeps refusing this head for the same reason.
                let refused = (head.to_string(), message.clone());
                if self.seen.refused.as_ref() != Some(&refused) {
                    eprintln!("slice-merge: GitHub refused to merge {repo}#{number}: {message}");
                    log("refused", message.clone(), vec![]);
                    self.seen.refused = Some(refused);
                }
                let situation = Situation {
                    decision: &decision,
                    missing_rules: false,
                    paused: None,
                    refused: Some(&message),
                    report: Some(self.report),
                };
                // Remembered as judged even when the check run can't be updated: a refusal is sent again only after
                // [`RETRY_REFUSED`], or once the pull request or its base commit changes.
                self.post(head, &situation);
                self.seen.retry = Some(Instant::now() + RETRY_REFUSED);
                true
            }
            Err(e) => {
                if self.action_failed(head, format!("Can't merge {repo}#{number}: {e}")) {
                    log("failed", e.to_string(), vec![]);
                }
                false
            }
        }
    }

    /// The verdict on `pr`, read again right before the merge, judged as the poll judged its first read: with `key`'s
    /// rules and settings, the App's first sight of the head, and Jev's results, which come from memory for the same
    /// head and statements.
    fn judge_again(&self, key: &Key, pr: PrRead) -> Decision {
        let PrRead {
            mut snapshot,
            patches,
            merge_base,
            ..
        } = pr;
        snapshot.head_since = snapshot.head_since.max(self.report.head_seen);
        let job = (patches.as_slice(), merge_base.as_str());
        let (rules, settings) = (&key.rules, &key.settings);
        snapshot.jev = self
            .poller
            .jev_results(self.repo, self.token, rules, settings, &snapshot, job);
        decide(rules, settings, &[], &snapshot)
    }

    /// Asks GitHub to bring the branch up to date, once per head, unless the repository was paused since the verdict.
    fn update_branch(&mut self, head: &str) -> bool {
        let p = self.poller;
        let (repo, number) = (self.repo, self.number);
        let log = |outcome: &str, message: String| {
            p.log(
                repo,
                Some(number),
                Some(head),
                Event::UpdateBranch {
                    outcome: outcome.into(),
                    message,
                },
            )
        };
        if let Some(why) = p.paused_now(repo, true) {
            log("cancelled", why);
            return false;
        }
        let updated = act::update_branch(&p.github, self.token, repo, number, head);
        if updated.is_ok() {
            self.seen.failed = None;
        }
        match updated {
            Ok(Ok(())) => {
                eprintln!("slice-merge: asked GitHub to update the branch of {repo}#{number}");
                log("requested", String::new());
                self.seen.updated = Some(head.to_string());
                true
            }
            Ok(Err(message)) => {
                eprintln!(
                    "slice-merge: GitHub refused to update the branch of {repo}#{number}: {message}"
                );
                log("refused", message);
                self.seen.updated = Some(head.to_string());
                true
            }
            Err(e) => {
                let message = format!("Can't update the branch of {repo}#{number}: {e}");
                if self.action_failed(head, message) {
                    log("failed", e.to_string());
                }
                false
            }
        }
    }

    /// Records a failure for this pull request, logged once per change of its text.
    fn error(&mut self, head: &str, message: String) {
        let at = (self.repo, Some(self.number), Some(head));
        record(self.poller, &mut self.seen.error, at, message, self.stats);
    }

    /// Records a merge or branch update that failed, logged once per change of its text or head; a check run posted
    /// in between changes nothing. True when it was logged.
    fn action_failed(&mut self, head: &str, message: String) -> bool {
        let failed = (head.to_string(), message.clone());
        if self.seen.failed.as_ref() == Some(&failed) {
            self.stats.errors.push(message);
            return false;
        }
        self.seen.failed = Some(failed);
        let at = (self.repo, Some(self.number), Some(head));
        record(self.poller, &mut None, at, message, self.stats);
        true
    }
}

/// Records a failure in `stats` every time; logs it as an error at `at` (repository, pull request, head) and prints
/// it only when it differs from `last`, which then holds it.
fn record(
    poller: &Poller,
    last: &mut Option<String>,
    at: (&str, Option<u64>, Option<&str>),
    message: String,
    stats: &mut PollStats,
) {
    stats.errors.push(message.clone());
    if last.as_ref() != Some(&message) {
        eprintln!("slice-merge: {message}");
        let (repo, pr, head) = at;
        poller.log(
            repo,
            pr,
            head,
            Event::Error {
                message: message.clone(),
            },
        );
        *last = Some(message);
    }
}

/// Whether the App's own `Slice merge` check run already has a passing conclusion on GitHub (`success`, `neutral` or
/// `skipped`), so it cannot be why GitHub reports `mergeable_state == "blocked"`.
fn own_passing(own: Option<&OwnCheck>) -> bool {
    own.is_some_and(|c| {
        c.status == "completed"
            && matches!(
                c.conclusion.as_deref(),
                Some("success" | "neutral" | "skipped")
            )
    })
}

/// Why `decision`, judged right before the merge, doesn't merge under `rule` any more: the line that makes `rule` not
/// apply, else the new verdict's reasons, else the rule that decides now. `None` while `rule` makes it Ready.
fn not_ready(decision: &Decision, rule: &RuleRef) -> Option<String> {
    let shared = decision.shared.as_ref();
    if shared.is_some_and(|o| o.verdict == Verdict::Ready && o.rule.as_ref() == Some(rule)) {
        return None;
    }
    let why = if let Some(skip) = decision.skipped.iter().find(|s| s.rule == rule.name) {
        skip.text.clone()
    } else if let Some(o) = shared.filter(|o| o.verdict != Verdict::Ready) {
        let reasons: Vec<&str> = o
            .verdict
            .reasons()
            .iter()
            .map(|r| r.text.as_str())
            .collect();
        reasons.join("; ")
    } else {
        let other = shared.and_then(|o| o.rule.as_ref());
        format!(
            "{} decides it now",
            other.map_or("another rule", |r| r.name.as_str())
        )
    };
    Some(format!("{why} since the verdict"))
}

/// Where a failure to write the heads file is remembered, so it's logged once per change.
const HEADS_PLACE: &str = "heads file";

/// The error a poll records in `status.json`: its last.
fn last_error(stats: &PollStats) -> Option<String> {
    stats.errors.last().cloned()
}

/// The webhook secret: a private file, whitespace trimmed, not empty.
fn read_secret(path: &std::path::Path) -> Result<Vec<u8>, String> {
    let text = config::read_private(path)?;
    let secret = text.trim();
    if secret.is_empty() {
        return Err(format!("The webhook secret {} is empty", path.display()));
    }
    Ok(secret.as_bytes().to_vec())
}
