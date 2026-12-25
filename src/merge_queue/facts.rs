//! The facts a queue read adds to GitHub's snapshot of each pull request: its files and the merge base its diff
//! starts from (once per head and base), when
//! its head appeared (once per head), whether `Slice / door` posters maintain the repository (once per session), the
//! merge App's report on the head (every read, from a trusted App only) and the viewer's own progress (every read,
//! from the reviews record on disk).
//!
//! A fact that can't be read stays unknown, so the conditions that need it wait; the next refresh tries again. A head
//! GitHub shows no time for yet is asked again at most every [`ASK_SINCE_AGAIN`].

use crate::github::{HeadFiles, PrRead, Repo};
use slice_core::rules::app_report::{self, AppReport};
use slice_core::rules::{CheckKind, DOOR_STATUS, Snapshot, Viewer};
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

/// How long a head GitHub had no time for waits before it is asked again: GitHub adds check suites and pushes after
/// the fact, but a repository without CI may never have one.
pub(super) const ASK_SINCE_AGAIN: Duration = Duration::from_secs(5 * 60);

/// The most pull requests read at once, and the most files personal Jev reads at once. GitHub's secondary rate limits
/// punish many requests at the same time.
pub(super) const WORKERS: usize = 4;

/// Facts that never change once read.
#[derive(Clone, Default)]
pub(super) struct Cache {
    /// Changed files by (pull request, head, [`base_key`]): a retargeted pull request's files are read again.
    files: HashMap<(u32, String, String), HeadFiles>,
    /// The merge base by (pull request, head, [`base_key`]): where personal Jev reads removed lines, and what it keys
    /// a head's work by, so a push to the base branch that leaves it alone reads nothing again.
    merge_bases: HashMap<(u32, String, String), String>,
    /// When GitHub first showed each (pull request, head).
    since: HashMap<(u32, String), i64>,
    /// When each (pull request, head) GitHub had no time for was last asked.
    unknown: HashMap<(u32, String), Instant>,
    /// Whether each status poster has the maintain or admin role.
    maintainers: HashMap<String, bool>,
    /// The text of the trusted `Slice merge` run on each (pull request, head): the run's id and
    /// [`crate::github::merge::AppRun::version`] when read, and the text. Read again when either changes.
    texts: HashMap<(u32, String), (u64, String, String)>,
}

/// What one read found: the facts new to the cache, the viewer's viewed marks and drafted notes, and the merge App's
/// report on each head, by pull request.
#[derive(Default)]
pub(super) struct Facts {
    new: Cache,
    marks: HashMap<u32, Option<Marks>>,
    pub(super) reports: HashMap<u32, AppReport>,
}

/// Which GitHub App's `Slice merge` report the queue believes: the merge App this Slice set up for the repository's
/// owner, by slug; when it set up none, any App but GitHub Actions, whose runs a pull request's own workflow could
/// post.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Trust {
    /// The remembered App's slug.
    pub(crate) app: Option<String>,
}

impl Trust {
    fn trusts(&self, slug: &str) -> bool {
        match &self.app {
            Some(app) => slug.eq_ignore_ascii_case(app),
            None => !slug.is_empty() && !slug.eq_ignore_ascii_case("github-actions"),
        }
    }
}

/// Viewed marks (path to fingerprint) and how many review comments are queued unpublished.
type Marks = (BTreeMap<String, String>, usize);

impl Facts {
    /// [`Facts::read`] for every pull request in `prs`, at most [`WORKERS`] at once. Two workers may both ask about one
    /// `Slice / door` poster.
    pub(super) fn read_all(
        repo: &Repo,
        cache: &Cache,
        prs: &[(u32, PrRead)],
        trust: &Trust,
    ) -> Facts {
        spread(prs, |facts, (n, pr)| facts.read(repo, cache, *n, pr, trust))
    }

    /// Reads what `cache` doesn't have for pull request `n` at `pr`'s head and base, and the report of the App
    /// `trust` believes. Runs on a worker thread.
    pub(super) fn read(&mut self, repo: &Repo, cache: &Cache, n: u32, pr: &PrRead, trust: &Trust) {
        let snap = &pr.snap;
        self.marks
            .insert(n, crate::views::pull_requests::viewer_marks(repo, n));
        if snap.head.is_empty() {
            return;
        }
        let files_key = (n, snap.head.clone(), base_key(pr));
        if !cache.files.contains_key(&files_key)
            && let Ok(files) = repo.head_files(n, &snap.head, &snap.base)
        {
            self.new.files.insert(files_key.clone(), files);
        }
        if !cache.merge_bases.contains_key(&files_key)
            && let Ok(sha) = repo.merge_base(&pr.base_sha, &snap.head)
        {
            self.new.merge_bases.insert(files_key, sha);
        }
        if let Some(report) = self.report(repo, cache, n, pr, trust) {
            self.reports.insert(n, report);
        }
        let key = (n, snap.head.clone());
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

/// Runs `read` on every item, shared between at most [`WORKERS`] threads that each fill their own facts, and gives all
/// they found. Panics when one of them does.
pub(super) fn spread<T: Sync>(items: &[T], read: impl Fn(&mut Facts, &T) + Sync) -> Facts {
    let next = AtomicUsize::new(0);
    let work = || {
        let mut facts = Facts::default();
        while let Some(item) = items.get(next.fetch_add(1, Ordering::Relaxed)) {
            read(&mut facts, item);
        }
        facts
    };
    std::thread::scope(|s| {
        let workers: Vec<_> = (0..WORKERS.min(items.len()))
            .map(|_| s.spawn(work))
            .collect();
        let mut all = Facts::default();
        for worker in workers {
            let found = worker
                .join()
                .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
            all.new.keep(&found);
            all.marks.extend(found.marks);
            all.reports.extend(found.reports);
        }
        all
    })
}

/// What changed files are read against beside the head: the base branch and its commit. A retarget changes the
/// branch, and a push to the base its commit.
pub(super) fn base_key(pr: &PrRead) -> String {
    format!("{}@{}", pr.snap.base, pr.base_sha)
}

impl Facts {
    /// The newest `Slice merge` run on `pr`'s head that `trust` believes, as its report, when that report is about
    /// the head. Its text is read only when `cache` doesn't hold it for this run as GitHub now shows it. A run whose
    /// text can't be read is no report.
    fn report(
        &mut self,
        repo: &Repo,
        cache: &Cache,
        n: u32,
        pr: &PrRead,
        trust: &Trust,
    ) -> Option<AppReport> {
        let run = pr
            .app_runs
            .iter()
            .filter(|r| trust.trusts(&r.slug))
            .max_by_key(|r| r.id)?;
        let key = (n, pr.snap.head.clone());
        let text = match (&run.text, cache.texts.get(&key)) {
            (Some(text), _) => text.clone(),
            (None, Some((id, version, text))) if *id == run.id && *version == run.version => {
                text.clone()
            }
            (None, _) => {
                let text = repo.check_run_text(run.id).ok()?;
                self.new
                    .texts
                    .insert(key, (run.id, run.version.clone(), text.clone()));
                text
            }
        };
        app_report::read(&text).filter(|r| !pr.snap.head.is_empty() && r.head == pr.snap.head)
    }
}

impl Cache {
    /// Keeps what a read found.
    pub(super) fn keep(&mut self, facts: &Facts) {
        let new = &facts.new;
        self.files
            .extend(new.files.iter().map(|(k, v)| (k.clone(), v.clone())));
        self.merge_bases
            .extend(new.merge_bases.iter().map(|(k, v)| (k.clone(), v.clone())));
        self.since
            .extend(new.since.iter().map(|(k, v)| (k.clone(), *v)));
        self.unknown
            .extend(new.unknown.iter().map(|(k, v)| (k.clone(), *v)));
        for key in new.since.keys() {
            self.unknown.remove(key);
        }
        self.maintainers
            .extend(new.maintainers.iter().map(|(k, v)| (k.clone(), *v)));
        self.texts
            .extend(new.texts.iter().map(|(k, v)| (k.clone(), v.clone())));
    }

    /// Forgets the files and times of heads (and bases) no entry is at any more. `bases` holds each pull request's
    /// [`base_key`] as last read.
    pub(super) fn only(&mut self, entries: &[super::Entry], bases: &HashMap<u32, String>) {
        let current = |(n, head): &(u32, String)| {
            entries
                .iter()
                .any(|e| e.number == *n && e.snap.head == *head)
        };
        let kept = |(n, head, base): &(u32, String, String)| {
            current(&(*n, head.clone())) && bases.get(n) == Some(base)
        };
        self.files.retain(|key, _| kept(key));
        self.merge_bases.retain(|key, _| kept(key));
        self.since.retain(|key, _| current(key));
        self.texts.retain(|key, _| current(key));
        self.unknown.retain(|key, _| current(key));
    }

    /// Pull request `n`'s files at `head` against [`base_key`] `base`, when read.
    pub(super) fn head_files(&self, n: u32, head: &str, base: &str) -> Option<&HeadFiles> {
        self.files.get(&(n, head.to_owned(), base.to_owned()))
    }

    /// Pull request `n`'s merge base at `head` against [`base_key`] `base`, when read.
    pub(super) fn merge_base(&self, n: u32, head: &str, base: &str) -> Option<&str> {
        self.merge_bases
            .get(&(n, head.to_owned(), base.to_owned()))
            .map(String::as_str)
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

    /// `snap` (against [`base_key`] `base`) with its files, head time, posters' roles and the viewer `login`'s progress
    /// filled in.
    pub(super) fn fill(
        &self,
        n: u32,
        mut snap: Snapshot,
        base: &str,
        facts: &Facts,
        login: &str,
    ) -> Snapshot {
        let key = (n, snap.head.clone());
        let files = self
            .files
            .get(&(n, snap.head.clone(), base.to_owned()))
            .filter(|_| !snap.head.is_empty());
        if let Some(files) = files {
            snap.files = files.changed.clone();
            snap.too_many_files = files.changed.is_none();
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

/// Every open pull request's facts read one at a time, then by the workers, as sorted lines to compare. When a head's
/// unknown time was asked is left out: it differs between any two reads.
#[cfg(test)]
pub(crate) fn read_both_ways(repo: &Repo) -> [Vec<String>; 2] {
    let (cache, trust) = (Cache::default(), Trust::default());
    let prs = repo.merge_snapshots().unwrap();
    let mut one_by_one = Facts::default();
    for (n, pr) in &prs {
        one_by_one.read(repo, &cache, *n, pr, &trust);
    }
    [one_by_one, Facts::read_all(repo, &cache, &prs, &trust)].map(|facts| {
        let new = &facts.new;
        let mut out: Vec<String> = Vec::new();
        out.extend(new.files.iter().map(|f| format!("files {f:?}")));
        out.extend(new.merge_bases.iter().map(|b| format!("merge base {b:?}")));
        out.extend(new.since.iter().map(|s| format!("since {s:?}")));
        out.extend(new.unknown.keys().map(|k| format!("unknown {k:?}")));
        out.extend(new.maintainers.iter().map(|m| format!("maintainer {m:?}")));
        out.extend(new.texts.iter().map(|t| format!("text {t:?}")));
        out.extend(facts.marks.iter().map(|m| format!("marks {m:?}")));
        out.extend(facts.reports.iter().map(|r| format!("report {r:?}")));
        out.sort();
        out
    })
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
    fn spread_reads_each_item_once_with_at_most_four_workers() {
        use std::sync::Mutex;
        for len in [0, 1, 3, 4, 20] {
            let items: Vec<u32> = (0..len).collect();
            let threads = Mutex::new(std::collections::HashSet::new());
            let read = Mutex::new(Vec::new());
            let facts = spread(&items, |facts, n| {
                threads.lock().unwrap().insert(std::thread::current().id());
                read.lock().unwrap().push(*n);
                facts.marks.insert(*n, None);
            });
            let mut read = read.into_inner().unwrap();
            read.sort();
            assert_eq!(read, items, "{len} items");
            assert_eq!(facts.marks.len(), items.len(), "{len} items");
            assert!(threads.into_inner().unwrap().len() <= WORKERS.min(items.len()));
        }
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
            suite: String::new(),
        };
        let snap = Snapshot {
            checks: vec![door("slice-merge[bot]"), door("kk"), door("kk")],
            ..Snapshot::default()
        };
        assert_eq!(door_posters(&snap), ["kk"]);
    }
}
