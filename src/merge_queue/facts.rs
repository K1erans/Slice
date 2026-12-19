//! The facts a queue read adds to GitHub's snapshot of each pull request: its files and when its head appeared
//! (once per head), whether `Slice / door` posters maintain the repository (once per session), and the viewer's own
//! progress (every read, from the reviews record on disk).
//!
//! A fact that can't be read stays unknown, so the conditions that need it wait; the next refresh tries again. A head
//! GitHub shows no time for yet is asked again at most every [`ASK_SINCE_AGAIN`].

use crate::github::{HeadFiles, Repo};
use slice_core::rules::{CheckKind, DOOR_STATUS, Snapshot, Viewer};
use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, Instant};

/// How long a head GitHub had no time for waits before it is asked again: GitHub adds check suites and pushes after
/// the fact, but a repository without CI may never have one.
pub(super) const ASK_SINCE_AGAIN: Duration = Duration::from_secs(5 * 60);

/// Facts that never change once read.
#[derive(Clone, Default)]
pub(super) struct Cache {
    /// Changed files by (pull request, head).
    files: HashMap<(u32, String), HeadFiles>,
    /// When GitHub first showed each (pull request, head).
    since: HashMap<(u32, String), i64>,
    /// When each (pull request, head) GitHub had no time for was last asked.
    unknown: HashMap<(u32, String), Instant>,
    /// Whether each status poster has the maintain or admin role.
    maintainers: HashMap<String, bool>,
}

/// What one read found: the facts new to the cache, and the viewer's viewed marks and drafted notes by pull request.
#[derive(Default)]
pub(super) struct Facts {
    new: Cache,
    marks: HashMap<u32, Option<Marks>>,
}

/// Viewed marks (path to fingerprint) and how many review comments are queued unpublished.
type Marks = (BTreeMap<String, String>, usize);

impl Facts {
    /// Reads what `cache` doesn't have for pull request `n` at `snap`'s head. Runs on a worker thread.
    pub(super) fn read(&mut self, repo: &Repo, cache: &Cache, n: u32, snap: &Snapshot) {
        self.marks
            .insert(n, crate::views::pull_requests::viewer_marks(repo, n));
        if snap.head.is_empty() {
            return;
        }
        let key = (n, snap.head.clone());
        if !cache.files.contains_key(&key)
            && let Ok(files) = repo.head_files(n, &snap.head)
        {
            self.new.files.insert(key.clone(), files);
        }
        let now = Instant::now();
        if cache.ask_since(&key, now) {
            match repo.head_since(n, &snap.head) {
                Ok(Some(at)) => _ = self.new.since.insert(key, at),
                Ok(None) => _ = self.new.unknown.insert(key, now),
                Err(_) => {}
            }
        }
        for login in door_posters(snap) {
            if cache.maintainers.contains_key(&login) || self.new.maintainers.contains_key(&login) {
                continue;
            }
            if let Ok(maintains) = repo.maintainer(&login) {
                self.new.maintainers.insert(login, maintains);
            }
        }
    }
}

impl Cache {
    /// Keeps what a read found.
    pub(super) fn keep(&mut self, facts: &Facts) {
        let new = &facts.new;
        self.files
            .extend(new.files.iter().map(|(k, v)| (k.clone(), v.clone())));
        self.since
            .extend(new.since.iter().map(|(k, v)| (k.clone(), *v)));
        self.unknown
            .extend(new.unknown.iter().map(|(k, v)| (k.clone(), *v)));
        for key in new.since.keys() {
            self.unknown.remove(key);
        }
        self.maintainers
            .extend(new.maintainers.iter().map(|(k, v)| (k.clone(), *v)));
    }

    /// Forgets the files and times of heads no entry is at any more.
    pub(super) fn only(&mut self, entries: &[super::Entry]) {
        let current = |(n, head): &(u32, String)| {
            entries
                .iter()
                .any(|e| e.number == *n && e.snap.head == *head)
        };
        self.files.retain(|key, _| current(key));
        self.since.retain(|key, _| current(key));
        self.unknown.retain(|key, _| current(key));
    }

    /// Whether to ask GitHub when `key`'s head appeared: never once known, and an unknown one only every
    /// [`ASK_SINCE_AGAIN`].
    fn ask_since(&self, key: &(u32, String), now: Instant) -> bool {
        !self.since.contains_key(key)
            && self
                .unknown
                .get(key)
                .is_none_or(|asked| now.saturating_duration_since(*asked) >= ASK_SINCE_AGAIN)
    }

    /// `snap` with its files, head time, posters' roles and the viewer `login`'s progress filled in.
    pub(super) fn fill(&self, n: u32, mut snap: Snapshot, facts: &Facts, login: &str) -> Snapshot {
        let key = (n, snap.head.clone());
        let files = self.files.get(&key).filter(|_| !snap.head.is_empty());
        if let Some(files) = files {
            snap.files = files.changed.clone();
            snap.moved_from = files.moved_from.clone();
        }
        snap.head_since = self.since.get(&key).copied();
        for check in &mut snap.checks {
            if is_door(check)
                && let Some(poster) = &mut check.poster
            {
                poster.maintainer = self
                    .maintainers
                    .get(&poster.login)
                    .copied()
                    .unwrap_or(false);
            }
        }
        let marks = facts.marks.get(&n).and_then(Option::as_ref);
        snap.viewer = Some(Viewer {
            login: login.to_owned(),
            unread_files: marks.zip(files.filter(|f| f.changed.is_some())).map(
                |((viewed, _), files)| {
                    files
                        .fingerprints
                        .iter()
                        .filter(|(path, print)| viewed.get(path) != Some(print))
                        .count()
                },
            ),
            unpublished_comments: marks.map(|(_, notes)| *notes),
        });
        snap
    }
}

fn is_door(check: &slice_core::rules::CommitCheck) -> bool {
    check.kind == CheckKind::Status && check.name.trim() == DOOR_STATUS
}

/// Who posted `Slice / door` statuses on the pull request, each once. A bot never maintains: it isn't asked about.
fn door_posters(snap: &Snapshot) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for check in snap.checks.iter().filter(|c| is_door(c)) {
        if let Some(poster) = &check.poster
            && !poster.login.ends_with("[bot]")
            && !out.contains(&poster.login)
        {
            out.push(poster.login.clone());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use slice_core::rules::{CommitCheck, Poster};

    #[test]
    fn an_unknown_head_time_is_asked_again_only_after_five_minutes() {
        let key = (7, "abc".to_owned());
        let t = Instant::now();
        let mut cache = Cache::default();
        assert!(cache.ask_since(&key, t), "never asked");
        let mut facts = Facts::default();
        facts.new.unknown.insert(key.clone(), t);
        cache.keep(&facts);
        assert!(!cache.ask_since(&key, t + Duration::from_secs(61)));
        assert!(!cache.ask_since(&key, t + ASK_SINCE_AGAIN - Duration::from_secs(1)));
        assert!(cache.ask_since(&key, t + ASK_SINCE_AGAIN));
        assert!(
            cache.ask_since(&(7, "def".into()), t),
            "a new head is asked at once"
        );
        let mut known = Facts::default();
        known.new.since.insert(key.clone(), 1);
        cache.keep(&known);
        assert!(
            !cache.ask_since(&key, t + ASK_SINCE_AGAIN * 2),
            "a known time is final"
        );
    }

    #[test]
    fn bot_door_posters_are_never_asked_whether_they_maintain() {
        let door = |login: &str| CommitCheck {
            name: DOOR_STATUS.into(),
            kind: CheckKind::Status,
            state: slice_core::rules::CheckState::Passed,
            required: false,
            commit: "abc".into(),
            poster: Some(Poster {
                login: login.into(),
                maintainer: false,
            }),
            description: "Two-way door".into(),
            summary: String::new(),
            updated_at: 0,
        };
        let snap = Snapshot {
            checks: vec![door("slice-merge[bot]"), door("kk"), door("kk")],
            ..Snapshot::default()
        };
        assert_eq!(door_posters(&snap), ["kk"]);
    }
}
