//! Opt-in background fetch for real repositories: fetches the current remote every
//! [`INTERVAL_SECS`] without blocking the UI or manual Git actions, shows the last result,
//! and retries with capped backoff when offline.

use std::collections::HashMap;
use std::thread::JoinHandle;

use rune::Tx;

use super::{Action, Location, Snapshot, reload, replace_quiet};
use crate::state::{Route, State};
use crate::views::review::dialogs::posted::ago;

/// Seconds between successful automatic fetches (5 minutes).
pub const INTERVAL_SECS: f64 = 300.0;
/// Offline retry backoff schedule (30 s, 1 min, 2 min, then 5 min).
pub const RETRY_SECS: &[f64] = &[30.0, 60.0, 120.0, 300.0];

/// Result of the most recent fetch (background or manual) for the open repository.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum LastFetch {
    /// No fetch has finished for this repository yet.
    #[default]
    Never,
    /// Last fetch succeeded at clock time `at` with a short summary ("up to date" or "N commits to pull").
    Ok { at: f64, summary: String },
    /// Last fetch failed at `at`; `retry_at` is set when automatic fetch will retry.
    Failed {
        at: f64,
        error: String,
        retry_at: Option<f64>,
    },
}

#[derive(Default)]
pub struct AutoFetch {
    pub last: LastFetch,
    failures: u32,
    next_due: Option<f64>,
    now: f64,
    /// Whole minutes shown by the last rendered age, so we repaint only when the minute turns.
    shown_mins: Option<u64>,
    /// Unfinished background fetches keyed by repository location. Survives repository switches
    /// so returning to a repository never duplicates or races an earlier slow fetch.
    inflight: HashMap<Location, BgJob>,
}

struct BgJob {
    runs: u64,
    remote: String,
    handle: JoinHandle<BgReply>,
}

pub(super) enum BgReply {
    Ok(Snapshot),
    Err(String),
}

impl AutoFetch {
    /// Clears the displayed fetch status when switching repositories or returning to the demo,
    /// while keeping unfinished workers tracked per location until they finish.
    pub fn reset(&mut self) {
        self.last = LastFetch::Never;
        self.failures = 0;
        self.next_due = None;
        self.shown_mins = None;
    }

    /// True while a background fetch for `location` is in flight.
    pub fn running_for(&self, location: Option<&Location>) -> bool {
        location.is_some_and(|loc| self.inflight.contains_key(loc))
    }

    /// True while any background fetch thread is in flight (never counts as `Workspace::busy`).
    #[cfg(test)]
    pub fn running(&self) -> bool {
        !self.inflight.is_empty()
    }

    /// Seconds until the next scheduled background fetch is due from the last polled clock.
    #[cfg(test)]
    pub fn time_until_due(&self) -> f64 {
        let due = self.next_due.unwrap_or(match &self.last {
            LastFetch::Never => self.now,
            LastFetch::Ok { at, .. } => *at + INTERVAL_SECS,
            LastFetch::Failed { retry_at, at, .. } => retry_at.unwrap_or(*at + retry_delay(1)),
        });
        (due - self.now).max(0.0)
    }

    /// Takes any in-flight background fetch handle (with the remote it fetched) for `location`
    /// so a foreground Git action, Refresh or reopen can wait for it on its own worker thread.
    pub(super) fn take_in_flight(&mut self, location: &Location) -> Option<(String, JoinHandle<BgReply>)> {
        if let Some(job) = self.inflight.remove(location) {
            return Some((job.remote, job.handle));
        }
        if let Location::Local(path) = location
            && let Ok(canon) = path.canonicalize()
            && let Some(job) = self.inflight.remove(&Location::Local(canon))
        {
            return Some((job.remote, job.handle));
        }
        None
    }

    /// Short toolbar label and whether it represents a failure.
    pub fn toolbar_status(&self, auto_fetch: bool, running: bool) -> Option<(String, bool)> {
        match &self.last {
            LastFetch::Never => None,
            LastFetch::Ok { at, .. } => Some((format!("Fetched {}", ago(self.now - *at)), false)),
            LastFetch::Failed { retry_at, .. } => {
                let label = if auto_fetch && (retry_at.is_some() || running) {
                    "Fetch failed · retrying"
                } else {
                    "Fetch failed"
                };
                Some((label.into(), true))
            }
        }
    }

    /// Detailed tooltip for the toolbar status.
    pub fn tooltip(
        &self,
        remote: &str,
        auto_fetch: bool,
        running: bool,
        can_retry: bool,
    ) -> Option<String> {
        match &self.last {
            LastFetch::Never => None,
            LastFetch::Ok { at, summary } => {
                let mut text = format!("Fetched {remote} {} · {summary}", ago(self.now - *at));
                if auto_fetch {
                    if running {
                        text.push_str(". Fetching now…");
                    } else if let Some(due) = self.next_due {
                        let remaining = due - self.now;
                        if remaining > 0.0 {
                            text.push_str(&format!(
                                ". Next automatic fetch {}.",
                                in_duration(remaining)
                            ));
                        }
                    }
                }
                Some(text)
            }
            LastFetch::Failed { at, error, retry_at } => {
                let mut text = format!(
                    "Last fetch from {remote} failed {}: {error}",
                    ago(self.now - *at)
                );
                if auto_fetch {
                    if running {
                        text.push_str(". Retrying now…");
                    } else if let Some(due) = retry_at {
                        let remaining = *due - self.now;
                        if remaining <= 0.0 {
                            text.push_str(". Retrying now…");
                        } else {
                            text.push_str(&format!(". Retrying {}.", in_duration(remaining)));
                        }
                    }
                }
                if can_retry {
                    text.push_str(" Click to fetch now.");
                }
                Some(text)
            }
        }
    }

    /// Short "Last fetched …" phrase for the idle Sync button tooltip.
    pub fn last_fetched_age(&self) -> Option<String> {
        match &self.last {
            LastFetch::Ok { at, .. } => Some(ago(self.now - *at)),
            _ => None,
        }
    }

    /// Helper sentence for Settings → Git → Fetch automatically.
    pub fn settings_helper(&self, auto_fetch: bool, has_remote: bool, running: bool) -> String {
        let base = "Fetch from the remote in the background every 5 minutes. Retries automatically when offline.";
        if !has_remote {
            return base.into();
        }
        match &self.last {
            LastFetch::Never => base.into(),
            LastFetch::Ok { at, summary } => {
                format!("{base} Last fetched {} ({summary}).", ago(self.now - *at))
            }
            LastFetch::Failed { at, retry_at, .. } => {
                if auto_fetch && running {
                    format!("{base} Last fetch failed {}; retrying now…", ago(self.now - *at))
                } else if auto_fetch && let Some(due) = retry_at {
                    let remaining = *due - self.now;
                    if remaining <= 0.0 {
                        format!("{base} Last fetch failed {}; retrying now…", ago(self.now - *at))
                    } else {
                        format!(
                            "{base} Last fetch failed {}; retrying {}.",
                            ago(self.now - *at),
                            in_duration(remaining)
                        )
                    }
                } else {
                    format!("{base} Last fetch failed {}.", ago(self.now - *at))
                }
            }
        }
    }

    /// Seeds a deterministic state for headless scenes (never starts a background job).
    pub fn set_scene(&mut self, now: f64, last: LastFetch) {
        self.now = now;
        self.last = last;
        self.next_due = None;
        self.inflight.clear();
    }
}

/// Called when the user toggles `Settings::auto_fetch` in Settings → Git.
pub fn toggled(s: &mut State) {
    let af = &mut s.local.auto_fetch;
    if s.settings.auto_fetch {
        af.failures = 0;
        af.next_due = match &af.last {
            LastFetch::Never | LastFetch::Failed { .. } => Some(af.now),
            LastFetch::Ok { at, .. } => Some(*at + INTERVAL_SECS),
        };
    } else {
        af.next_due = None;
        if let LastFetch::Failed { retry_at, .. } = &mut af.last {
            *retry_at = None;
        }
    }
}

/// Records a successful manual Fetch or Pull so the background timer resets from now.
pub(super) fn record_manual_ok(s: &mut State, now: f64) {
    let summary = summary_from_state(s);
    let af = &mut s.local.auto_fetch;
    af.now = now;
    af.failures = 0;
    af.last = LastFetch::Ok { at: now, summary };
    af.shown_mins = Some(0);
    af.next_due = s.settings.auto_fetch.then_some(now + INTERVAL_SECS);
    s.last_fetched = "just now".into();
}

/// Schedules the next automatic fetch a full interval from `now` without updating `last`
/// (used when a joined background fetch succeeded but the foreground snapshot reload failed).
pub(super) fn defer_next(s: &mut State, now: f64) {
    let af = &mut s.local.auto_fetch;
    af.now = now;
    af.next_due = s.settings.auto_fetch.then_some(now + INTERVAL_SECS);
}

/// Records a failed manual Fetch so the visible status reflects it (and retries if auto-fetch is on).
pub(super) fn record_manual_err(s: &mut State, now: f64, err: &str) {
    let af = &mut s.local.auto_fetch;
    af.now = now;
    af.failures = af.failures.saturating_add(1);
    let retry_at = s.settings.auto_fetch.then_some(now + retry_delay(af.failures));
    af.last = LastFetch::Failed {
        at: now,
        error: short_error(err),
        retry_at,
    };
    af.shown_mins = Some(0);
    af.next_due = retry_at;
}

fn blocked_by_app_mode(s: &State) -> bool {
    s.route == Route::Welcome
        || s.local.busy()
        || s.local.confirmation.is_some()
        || s.merge.is_some()
        || s.github.live.is_some()
        || s.github.busy()
}

/// Poll background fetch: reap completed fetches, update age labels on minute boundaries,
/// and start due fetches when enabled, visible and idle.
pub(super) fn poll(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    let mut changed = tick_age(&mut s.local.auto_fetch, now, tx);

    let finished: Vec<Location> = s
        .local
        .auto_fetch
        .inflight
        .iter()
        .filter(|(_, job)| job.handle.is_finished())
        .map(|(loc, _)| loc.clone())
        .collect();
    if !s.local.auto_fetch.inflight.is_empty() && finished.len() < s.local.auto_fetch.inflight.len()
    {
        tx.wake_at(now + 0.05);
    }

    let mut completed_current = false;
    for loc in finished {
        let Some(job) = s.local.auto_fetch.inflight.remove(&loc) else {
            continue;
        };
        let reply = job
            .handle
            .join()
            .unwrap_or_else(|_| BgReply::Err("Background fetch stopped.".into()));
        if s.local.location.as_ref() != Some(&loc) {
            continue;
        }
        completed_current = true;
        let stale = job.runs != s.local.runs
            || s.local.target.as_ref().and_then(|t| t.remote.as_deref()) != Some(job.remote.as_str())
            || blocked_by_app_mode(s);
        if stale {
            if s.settings.auto_fetch {
                let af = &mut s.local.auto_fetch;
                let due = match &af.last {
                    LastFetch::Failed { retry_at: Some(t), .. } => {
                        (*t).max(now + retry_delay(af.failures.max(1)))
                    }
                    _ => now + INTERVAL_SECS,
                };
                if af.next_due.is_none() {
                    af.next_due = Some(due);
                }
                if let Some(next) = af.next_due {
                    tx.wake_at(next);
                }
            }
            continue;
        }
        match reply {
            BgReply::Ok(snapshot) => {
                let summary = summary_from_snapshot(&snapshot);
                replace_quiet(s, snapshot);
                let af = &mut s.local.auto_fetch;
                af.failures = 0;
                af.last = LastFetch::Ok { at: now, summary };
                af.shown_mins = Some(0);
                af.next_due = s.settings.auto_fetch.then_some(now + INTERVAL_SECS);
                s.last_fetched = "just now".into();
                if let Some(due) = af.next_due {
                    tx.wake_at(due);
                }
                tx.wake_at(now + 60.0);
                changed = true;
            }
            BgReply::Err(err) => {
                let af = &mut s.local.auto_fetch;
                af.failures = af.failures.saturating_add(1);
                let retry_at = s.settings.auto_fetch.then_some(now + retry_delay(af.failures));
                af.last = LastFetch::Failed {
                    at: now,
                    error: short_error(&err),
                    retry_at,
                };
                af.shown_mins = Some(0);
                af.next_due = retry_at;
                if let Some(due) = retry_at {
                    tx.wake_at(due);
                }
                changed = true;
            }
        }
    }
    if completed_current {
        return changed;
    }

    if !s.settings.auto_fetch || blocked_by_app_mode(s) {
        return changed;
    }
    let (Some(target), Some(location)) = (s.local.target.clone(), s.local.location.clone()) else {
        return changed;
    };
    let Some(remote) = target.remote.clone() else {
        return changed;
    };
    if s.local.auto_fetch.inflight.contains_key(&location) {
        return changed;
    }

    let due = *s.local.auto_fetch.next_due.get_or_insert_with(|| {
        match &s.local.auto_fetch.last {
            LastFetch::Never => now,
            LastFetch::Ok { at, .. } => *at + INTERVAL_SECS,
            LastFetch::Failed { retry_at, at, .. } => retry_at.unwrap_or(*at + retry_delay(1)),
        }
    });
    if !tx.window_visible() {
        // Hidden: keep the due time; Rune polls again when the window shows.
        return changed;
    }
    if now < due {
        tx.wake_at(due);
        return changed;
    }

    let runs = s.local.runs;
    let loc = location.clone();
    let handle = std::thread::spawn(move || {
        let backend = loc.backend();
        match backend
            .connect()
            .and_then(|()| backend.apply(&target, &Action::Fetch))
            .and_then(|()| reload(&backend, loc.path()))
        {
            Ok(snap) => BgReply::Ok(snap),
            Err(err) => BgReply::Err(err),
        }
    });
    s.local.auto_fetch.next_due = None;
    s.local.auto_fetch.inflight.insert(location, BgJob { runs, remote, handle });
    tx.wake_at(now + 0.05);
    changed
}

fn tick_age(af: &mut AutoFetch, now: f64, tx: &mut Tx) -> bool {
    af.now = now;
    let at = match &af.last {
        LastFetch::Never => return false,
        LastFetch::Ok { at, .. } | LastFetch::Failed { at, .. } => *at,
    };
    let mins = ((now - at).max(0.0) / 60.0).floor() as u64;
    tx.wake_at(at + (mins + 1) as f64 * 60.0);
    if af.shown_mins == Some(mins) {
        return false;
    }
    af.shown_mins = Some(mins);
    true
}

pub(crate) fn retry_delay(failures: u32) -> f64 {
    let idx = failures.saturating_sub(1) as usize;
    RETRY_SECS[idx.min(RETRY_SECS.len() - 1)]
}

fn summary_from_snapshot(snap: &Snapshot) -> String {
    match snap.branches.get(snap.current) {
        Some(b) if b.published && b.behind == 1 => "1 commit to pull".into(),
        Some(b) if b.published && b.behind > 1 => format!("{} commits to pull", b.behind),
        _ => "up to date".into(),
    }
}

fn summary_from_state(s: &State) -> String {
    match s.branches.get(s.current_branch) {
        Some(b) if b.published && b.behind == 1 => "1 commit to pull".into(),
        Some(b) if b.published && b.behind > 1 => format!("{} commits to pull", b.behind),
        _ => "up to date".into(),
    }
}

fn short_error(err: &str) -> String {
    let line = err
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("Could not reach the remote");
    let mut out: String = line.chars().take(140).collect();
    if line.chars().count() > 140 {
        out.push('…');
    }
    out
}

fn in_duration(secs: f64) -> String {
    let secs = secs.max(0.0).ceil() as u64;
    if secs < 60 {
        format!("in {} s", secs.max(1))
    } else {
        let mins = (secs + 30) / 60;
        format!("in {mins} min")
    }
}
