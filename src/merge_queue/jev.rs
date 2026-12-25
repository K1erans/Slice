//! Personal rules' Jev statements, scored by Slice itself. The merge App never sees a viewer's personal rules, so
//! Slice asks Jev for them through the desktop client ([`crate::jev`]) with the key connected in Settings → Guided
//! review. It asks exactly as the App does, with the App's own code in slice-core: the same files
//! ([`slice_core::rules::jev::judged_files`]), the same chunks ([`slice_core::rules::jev::read_chunks`], lines a change
//! only removes read at the merge base), the same request and [`MODEL`]; a chunk longer than
//! [`slice_core::rules::jev::MAX_CODE`] is Unreadable, never cut.
//!
//! Only statements a personal rule names and no shared rule that applies to the pull request names, and only on
//! pull requests where that rule is one of the viewer's steps, are ever sent. Scores are cached on this device by [`cache_key`] in `jev-scores.json` (mode 0600, in Slice's
//! config folder), so reopening a pull request or restarting Slice asks nothing again. A queue read that brings a
//! different `jev.skip` reads every head's files again, since the skipped files decide which chunks are judged.
//!
//! One job runs at a time, off the UI thread. A failure other than a refused key (a rate limit, an overload, no
//! connection) is shown on the step and not asked about again until the head changes or the viewer chooses Re-run.
//! Re-run asks for every score again, except those the failed attempts since the last finished run got themselves.
//! A refused key is shown on every step until a queue read or a Re-run finds another key.

use crate::github::{FilePatch, Repo};
use slice_core::rules::jev::{Chunk, FileDiff, Judged, MODEL, cache_key, read_chunks};
use slice_core::rules::{ChunkScore, JevState};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;

#[cfg(test)]
mod tests;

/// The most scores kept on this device; past it the oldest go.
const MAX_SCORES: usize = 20_000;
/// The cache's file name in Slice's config folder.
const SCORES_FILE: &str = "jev-scores.json";
/// What a personal Jev statement says while no Jev key is connected.
pub(crate) const NO_KEY: &str = "Connect Jev in Settings to score this";

/// One pull request at one head, with the merge base its diff starts from: what Slice knows of its chunks. A push to
/// the base branch leaves the merge base, and so what Slice read, alone.
pub(super) type HeadKey = (u32, String, String);

/// Personal Jev's scores, what is known of each head, and the job in flight.
#[derive(Default)]
pub(crate) struct Personal {
    scores: Arc<Mutex<Scores>>,
    /// The scores file has been read.
    loaded: bool,
    heads: HashMap<HeadKey, Known>,
    /// The fingerprint of a key Jev turned down: no job sends it again.
    refused: Option<String>,
    /// The last job found no key, though Settings says one is connected.
    no_key: bool,
    job: Option<Job>,
    /// Re-runs asked for while a job ran.
    again: HashSet<HeadKey>,
    /// Where Jev is reached. Tests point it at a stand-in server.
    #[cfg(test)]
    pub(crate) base: Option<String>,
}

/// What Slice knows of one head.
#[derive(Clone, Debug, Default)]
struct Known {
    /// Its chunks, or the label of a file or chunk Jev can't read. `None` until a job reads it.
    chunks: Option<Result<Vec<Chunk>, String>>,
    /// Why the last job couldn't score it; it isn't asked about again until a Re-run.
    failed: Option<String>,
    /// The scores bought by the attempts that stopped partway since the last run that finished, by [`cache_key`]:
    /// a Re-run keeps them.
    got: HashSet<String>,
}

struct Job {
    heads: HashSet<HeadKey>,
    /// Started before the review settings' `jev.skip` changed: what it read is dropped when it lands.
    stale: bool,
    /// Heads a Re-run asked for.
    forced: HashSet<HeadKey>,
    handle: JoinHandle<Done>,
}

/// One head's work for a job.
#[derive(Clone, Debug)]
pub(super) struct Ask {
    pub(super) key: HeadKey,
    /// The statements to score, each once.
    pub(super) statements: Vec<String>,
    /// The files to judge.
    pub(super) files: Vec<Judged>,
    /// Asked again whatever the cache holds, except for `got`.
    pub(super) forced: bool,
    /// What the attempts that stopped partway already got ([`Personal::got`]).
    pub(super) got: HashSet<String>,
}

/// What a job learned.
#[derive(Default)]
struct Done {
    chunks: Vec<(HeadKey, Result<Vec<Chunk>, String>)>,
    failed: Vec<(HeadKey, String)>,
    /// Heads whose scoring stopped partway, with every score a Re-run keeps.
    got: Vec<(HeadKey, HashSet<String>)>,
    /// The key was turned down: its fingerprint.
    refused: Option<String>,
    /// Some key was found and not turned down.
    key_worked: bool,
    no_key: bool,
}

impl Personal {
    /// The state of `statement` on `head`, as the step shows it. `connected`: Settings has a Jev key.
    pub(super) fn state(&self, head: &HeadKey, statement: &str, connected: bool) -> JevState {
        if !connected || self.no_key {
            return JevState::Unavailable(NO_KEY.into());
        }
        if self.refused.is_some() {
            return JevState::Unavailable(crate::jev::REFUSED.into());
        }
        if self.job.as_ref().is_some_and(|j| j.forced.contains(head)) {
            return JevState::Pending;
        }
        let Some(known) = self.heads.get(head) else {
            return JevState::Pending;
        };
        if let Some(why) = &known.failed {
            return JevState::Unavailable(failed_text(why));
        }
        match &known.chunks {
            None => JevState::Pending,
            Some(Err(label)) => JevState::Unreadable(label.clone()),
            Some(Ok(chunks)) => {
                let scores = lock(&self.scores);
                let mut out = Vec::new();
                for c in chunks {
                    match scores.get(&cache_key(statement, &c.text, MODEL)) {
                        Some(score) => out.push(ChunkScore {
                            chunk: c.label(),
                            score,
                        }),
                        None => return JevState::Pending,
                    }
                }
                JevState::Scored(out)
            }
        }
    }

    /// Whether `head` needs a job for `statements`: not read yet, or a score missing, and no failure on show.
    pub(super) fn needs(&self, head: &HeadKey, statements: &[String]) -> bool {
        let Some(known) = self.heads.get(head) else {
            return true;
        };
        if known.failed.is_some() {
            return false;
        }
        match &known.chunks {
            None => true,
            Some(Err(_)) => false,
            Some(Ok(chunks)) => {
                let scores = lock(&self.scores);
                statements.iter().any(|s| {
                    chunks
                        .iter()
                        .any(|c| scores.get(&cache_key(s, &c.text, MODEL)).is_none())
                })
            }
        }
    }

    /// Remembers that `head`'s files can't be judged (no patch, or one that doesn't parse): the file's path.
    pub(super) fn unreadable(&mut self, head: HeadKey, path: String) {
        self.heads.entry(head).or_default().chunks = Some(Err(path));
    }

    /// A job is running.
    pub(super) fn busy(&self) -> bool {
        self.job.is_some()
    }

    /// A job is scoring pull request `n`.
    pub(crate) fn running(&self, n: u32) -> bool {
        self.job
            .as_ref()
            .is_some_and(|j| j.heads.iter().any(|h| h.0 == n))
    }

    /// The job finished.
    pub(super) fn landed(&self) -> bool {
        self.job.as_ref().is_some_and(|j| j.handle.is_finished())
    }

    /// Whether a job may start now. `fresh`: after a queue read or a Re-run; otherwise a refused or missing key
    /// stops it, so a finished job never starts another that only finds the same key.
    pub(super) fn may_start(&self, fresh: bool) -> bool {
        self.job.is_none() && (fresh || (self.refused.is_none() && !self.no_key))
    }

    /// The scores a Re-run on `head` keeps: those its attempts that stopped partway got.
    pub(super) fn got(&self, head: &HeadKey) -> HashSet<String> {
        self.heads
            .get(head)
            .map(|k| k.got.clone())
            .unwrap_or_default()
    }

    /// Re-run on `head`: forget its failure and ask again for all but [`Self::got`], whatever the cache holds.
    pub(super) fn rerun(&mut self, head: HeadKey) {
        if let Some(known) = self.heads.get_mut(&head) {
            known.failed = None;
        }
        self.again.insert(head);
    }

    /// A Re-run waits for a job.
    pub(super) fn has_again(&self) -> bool {
        !self.again.is_empty()
    }

    /// Heads a Re-run asked for, taken.
    pub(super) fn take_again(&mut self) -> HashSet<HeadKey> {
        std::mem::take(&mut self.again)
    }

    /// Starts one job for `asks` on `repo`.
    pub(super) fn start(&mut self, repo: &Repo, asks: Vec<Ask>) {
        if asks.is_empty() || self.job.is_some() {
            return;
        }
        let path = self.load();
        let base = self.base();
        let heads = asks.iter().map(|a| a.key.clone()).collect();
        let forced = asks
            .iter()
            .filter(|a| a.forced)
            .map(|a| a.key.clone())
            .collect();
        let (repo, scores, refused) = (repo.clone(), self.scores.clone(), self.refused.clone());
        let handle =
            std::thread::spawn(move || run(&repo, asks, &base, &scores, path.as_deref(), refused));
        self.job = Some(Job {
            heads,
            stale: false,
            forced,
            handle,
        });
    }

    /// Takes a finished job's results. True when it ran.
    pub(super) fn land(&mut self) -> bool {
        if !self.landed() {
            return false;
        }
        let Some(job) = self.job.take() else {
            return false;
        };
        let done = job.handle.join().unwrap_or_else(|_| Done {
            failed: job
                .heads
                .iter()
                .map(|h| (h.clone(), "Slice's Jev check stopped.".to_owned()))
                .collect(),
            ..Done::default()
        });
        self.no_key = done.no_key;
        if done.refused.is_some() {
            self.refused = done.refused;
        } else if done.key_worked {
            self.refused = None;
        }
        // Its scores still hold (they are keyed by the code), but not which files it read.
        if job.stale {
            return true;
        }
        for (head, chunks) in done.chunks {
            let known = self.heads.entry(head).or_default();
            known.chunks = Some(chunks);
            known.failed = None;
            known.got.clear();
        }
        for (head, why) in done.failed {
            self.heads.entry(head).or_default().failed = Some(why);
        }
        for (head, got) in done.got {
            self.heads.entry(head).or_default().got = got;
        }
        true
    }

    /// The review settings' `jev.skip` changed, so which files are judged may have too: every head is read again,
    /// and a job running now is stale.
    pub(super) fn skip_changed(&mut self) {
        self.heads.clear();
        if let Some(job) = &mut self.job {
            job.stale = true;
        }
    }

    /// Forgets heads no pull request is at any more.
    pub(super) fn only(&mut self, current: &HashSet<HeadKey>) {
        self.heads.retain(|h, _| current.contains(h));
    }

    fn base(&self) -> String {
        #[cfg(test)]
        if let Some(base) = &self.base {
            return base.clone();
        }
        crate::jev::BASE.to_owned()
    }

    /// Reads the scores file once; its path, when Slice has a config folder.
    fn load(&mut self) -> Option<PathBuf> {
        let path = crate::theme::store::config_dir().map(|d| d.join(SCORES_FILE));
        if !self.loaded {
            self.loaded = true;
            if let Some(path) = &path {
                *lock(&self.scores) = Scores::load(path);
            }
        }
        path
    }
}

/// How a failure reads on the step.
fn failed_text(why: &str) -> String {
    let why = why.trim();
    let stop = if why.ends_with('.') { "" } else { "." };
    format!("Jev couldn't score it. {why}{stop} Re-run to try again.")
}

/// The job: finds the key, reads each head's chunks it doesn't know, and scores what the cache lacks (for a
/// forced head, everything its failed attempts didn't get). Saves each head's new scores before the next head.
fn run(
    repo: &Repo,
    asks: Vec<Ask>,
    base: &str,
    scores: &Mutex<Scores>,
    path: Option<&Path>,
    refused: Option<String>,
) -> Done {
    let mut done = Done::default();
    let Some(key) = crate::jev::load_key() else {
        done.no_key = true;
        return done;
    };
    let print = blake3::hash(key.as_bytes()).to_hex().to_string();
    if refused.as_deref() == Some(print.as_str()) {
        done.refused = Some(print);
        return done;
    }
    for ask in asks {
        let (head, merge_base) = (&ask.key.1, &ask.key.2);
        // Only this head's files are read together; heads and scores go one at a time.
        let chunks = match read_files(&ask.files, head, merge_base, |path, at| {
            repo.file_at(path, at)
        }) {
            Ok(chunks) => chunks,
            Err(why) => {
                done.failed.push((ask.key, why));
                continue;
            }
        };
        done.chunks.push((ask.key.clone(), chunks.clone()));
        let Ok(chunks) = chunks else { continue };
        let mut bought = Vec::new();
        let stopped = 'ask: {
            for statement in &ask.statements {
                for chunk in &chunks {
                    let id = cache_key(statement, &chunk.text, MODEL);
                    if (!ask.forced || ask.got.contains(&id)) && lock(scores).get(&id).is_some() {
                        continue;
                    }
                    match crate::jev::score(&key, statement, &chunk.text, base) {
                        Ok(score) => {
                            lock(scores).buy(id.clone(), score);
                            bought.push(id);
                        }
                        Err(e) => break 'ask Some(e),
                    }
                }
            }
            None
        };
        if let Some(path) = path {
            // What a failed save leaves unsaved goes with the next one.
            let _ = save_bought(path, scores);
        }
        let Some(stopped) = stopped else { continue };
        let mut got = ask.got;
        got.extend(bought);
        done.got.push((ask.key.clone(), got));
        match stopped {
            crate::jev::ScoreError::Refused => {
                done.refused = Some(print);
                break;
            }
            crate::jev::ScoreError::Failed(why) => done.failed.push((ask.key, why)),
        }
    }
    done.key_worked = done.refused.is_none();
    done
}

/// Adds the bought scores no save has written yet to the scores file at `path`, one job at a time: a job left over
/// from before a disconnect may still be scoring beside the current one, and neither may drop or age what the other
/// saved.
fn save_bought(path: &Path, scores: &Mutex<Scores>) -> std::io::Result<()> {
    static FILE: Mutex<()> = Mutex::new(());
    let _one = lock(&FILE);
    let unsaved = lock(scores).unsaved.clone();
    if unsaved.is_empty() {
        return Ok(());
    }
    let mut saved = Scores::read(path)?;
    for (id, score) in &unsaved {
        saved.insert(id.clone(), *score);
    }
    saved.save(path)?;
    lock(scores).unsaved.drain(..unsaved.len());
    Ok(())
}

/// A changed file as [`slice_core::rules::jev::judged_files`] picks from.
pub(super) fn diff(p: &FilePatch) -> FileDiff<'_> {
    FileDiff {
        path: &p.path,
        previous: p.previous.as_deref(),
        patch: p.patch.as_deref(),
    }
}

/// Scores by [`cache_key`], oldest first, at most [`MAX_SCORES`].
#[derive(Default)]
pub(super) struct Scores {
    scores: HashMap<String, f64>,
    order: VecDeque<String>,
    /// Bought scores the file doesn't have yet, oldest first.
    unsaved: Vec<(String, f64)>,
}

impl Scores {
    /// The scores saved at `path`; empty when there are none or the file can't be read. Entries that aren't a score
    /// in 0..=1 are skipped.
    pub(super) fn load(path: &Path) -> Scores {
        Self::read(path).unwrap_or_default()
    }

    /// The same, with an error when the file is there but can't be read, so a save doesn't replace it.
    fn read(path: &Path) -> std::io::Result<Scores> {
        let mut out = Scores::default();
        let bytes = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(out),
            Err(e) => return Err(e),
        };
        let Ok(entries) = serde_json::from_slice::<Vec<(String, f64)>>(&bytes) else {
            return Ok(out);
        };
        for (key, score) in entries {
            if (0.0..=1.0).contains(&score) {
                out.insert(key, score);
            }
        }
        Ok(out)
    }

    pub(super) fn get(&self, key: &str) -> Option<f64> {
        self.scores.get(key).copied()
    }

    /// Keeps `score` under `key`, replacing an older one; the oldest go past [`MAX_SCORES`].
    pub(super) fn insert(&mut self, key: String, score: f64) {
        if self.scores.insert(key.clone(), score).is_none() {
            self.order.push_back(key);
        }
        while self.order.len() > MAX_SCORES {
            if let Some(old) = self.order.pop_front() {
                self.scores.remove(&old);
            }
        }
    }

    /// Keeps a score just bought, for the next [`save_bought`] too.
    fn buy(&mut self, key: String, score: f64) {
        self.insert(key.clone(), score);
        self.unsaved.push((key, score));
    }

    /// Writes the scores to `path`, oldest first, as a private file (mode 0600) replaced whole.
    pub(super) fn save(&self, path: &Path) -> std::io::Result<()> {
        let entries: Vec<(&String, f64)> = self
            .order
            .iter()
            .filter_map(|k| self.scores.get(k).map(|s| (k, *s)))
            .collect();
        let text = serde_json::to_vec(&entries).map_err(std::io::Error::other)?;
        crate::private_file::write(path, &text)
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// What [`read_chunks`] gives for `files`, with at most [`WORKERS`](super::facts::WORKERS) of them read at once. Files
/// are handed out in order, and none after one that failed or can't be judged, so every file before the first such one
/// has been read and that one is the answer. Panics when a read does.
fn read_files(
    files: &[Judged],
    head: &str,
    base: &str,
    text: impl Fn(&str, &str) -> crate::github::Result<Option<String>> + Sync,
) -> crate::github::Result<Result<Vec<Chunk>, String>> {
    let next = AtomicUsize::new(0);
    let read = Mutex::new(Vec::new());
    std::thread::scope(|s| {
        for _ in 0..files.len().min(super::facts::WORKERS) {
            s.spawn(|| {
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some(file) = files.get(i) else { break };
                    let chunks = read_chunks(std::slice::from_ref(file), head, base, &text);
                    if !matches!(chunks, Ok(Ok(_))) {
                        // Past the last file: none is left to hand out.
                        next.store(files.len(), Ordering::Relaxed);
                    }
                    lock(&read).push((i, chunks));
                }
            });
        }
    });
    let mut read = read.into_inner().unwrap_or_else(|e| e.into_inner());
    read.sort_by_key(|(i, _)| *i);
    let mut all = Vec::new();
    for (_, chunks) in read {
        match chunks? {
            Ok(chunks) => all.extend(chunks),
            Err(label) => return Ok(Err(label)),
        }
    }
    Ok(Ok(all))
}
