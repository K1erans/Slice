//! AM-29: Jev on the server. Scores each Jev statement a rule asks about against every function-sized chunk of the
//! head's changed code ([`slice_core::rules::jev::chunks`]), with the App's own Typesafe key. Lines a change only
//! removes, with no code in their place, are judged by what was removed, read where the diff starts
//! ([`slice_core::rules::jev::removed_chunks`]). Lock files are the only files left out by name.
//!
//! [`JevServer::results`] never waits on Jev: scores already in the cache come back at once, the rest go to a worker
//! thread and read as Pending until it finishes and wakes the poller. Scores are cached by
//! [`slice_core::rules::jev::cache_key`] in `jev-cache.json`, so a restart doesn't pay for them again. The worker also
//! keeps each head's scores beside its chunks, so other heads filling the cache can't make it buy them twice. Without a
//! usable key file every statement is Unavailable with [`NOT_SET_UP`]. A changed file Jev can't read (no diff, a diff
//! that doesn't parse, no text from GitHub) that `jev.skip` doesn't leave out makes every statement Unreadable, with
//! its path; so does a chunk longer than Jev reads ([`MAX_CODE`]), with its label. Files are picked and cut in
//! slice-core ([`slice_core::rules::jev::judged_files`], [`slice_core::rules::jev::read_chunks`]), as Slice does
//! for personal rules.
//!
//! A head whose statements × chunks are more scores than the cache keeps ([`cache::MAX_ENTRIES`]) is never scored:
//! a restart would buy again the scores the cache dropped. Its statements are Unreadable, saying how many of each.
//!
//! A chunk Jev gave no score for (any failure but a refused key) isn't asked about again for [`RETRY_AFTER`]: its
//! statement reads as Pending meanwhile, so a lasting failure costs one Jev call per ten minutes, not one per poll.
//!
//! File text is read in the worker too, so [`JevServer::results`] only ever looks at memory: the first call for a
//! head is Pending until the worker has read its files, even when every score is already cached.

use crate::Wake;
use crate::config::Config;
use crate::github::{self, Auth, Github, Token};
use crate::read::FilePatch;
use base64::Engine;
use serde_json::Value;
use slice_core::rules::jev::{
    Chunk, FileDiff, Judged, cache_key, judged_files, read_chunks, request,
};
use slice_core::rules::{ChunkScore, JevResult, JevState, ReviewSettings};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

mod cache;
#[cfg(test)]
mod tests;

use cache::Cache;

/// The Jev model scores are asked of, and part of each cache key.
pub use slice_core::rules::jev::MODEL;
/// What a Jev condition says when the server has no usable key.
pub const NOT_SET_UP: &str = "Jev isn't set up on the server";
/// What every Jev condition says once Typesafe has turned the key down, until the server restarts.
const REFUSED: &str = "Jev refused the server's key";
/// One Jev request's whole time limit.
const TIMEOUT: Duration = Duration::from_secs(20);
/// The most code Jev is sent for one chunk, in characters.
pub use slice_core::rules::jev::MAX_CODE;
/// Jev's reply is a few hundred bytes; past this it isn't Jev.
const MAX_REPLY: u64 = 1 << 20;
/// Heads whose chunks stay in memory; the oldest are read again if they come back.
const KEPT_HEADS: usize = 256;
/// How long a chunk Jev gave no score for waits before it is asked about again.
const RETRY_AFTER: Duration = Duration::from_secs(10 * 60);
/// How often the cache is saved while one head's scores are being bought.
const SAVE_EVERY: Duration = Duration::from_secs(if cfg!(test) { 0 } else { 30 });

/// One pull request's Jev work.
#[derive(Clone, Copy, Debug)]
pub struct JevJob<'a> {
    /// `owner/name`.
    pub repo: &'a str,
    /// The head commit; new file text is read at it.
    pub head: &'a str,
    /// The commit the diff starts from; the text of removed lines is read at it.
    pub base: &'a str,
    /// The installation's token, for reading file contents.
    pub token: &'a Token,
    /// The statements the applying rules ask about, as the rules spell them.
    pub statements: &'a [String],
    /// The head's changed files.
    pub patches: &'a [FilePatch],
    /// The review settings in force: files they skip are left out.
    pub settings: &'a ReviewSettings,
}

/// The Jev worker and its cache.
pub struct JevServer {
    /// `None` without a usable key: nothing runs.
    running: Option<Running>,
}

struct Running {
    shared: Arc<Shared>,
    work: Sender<Work>,
}

/// What the poller's thread and the worker both see.
#[derive(Default)]
struct Shared {
    cache: Mutex<Cache>,
    heads: Mutex<Heads>,
    /// Heads with a job queued or running.
    busy: Mutex<HashSet<HeadId>>,
    /// Cache keys Jev gave no score for -> when they may be asked about again.
    failed: Mutex<HashMap<String, Instant>>,
    refused: AtomicBool,
}

impl Shared {
    /// Whether Jev failed on `key` less than [`RETRY_AFTER`] ago.
    fn failed_lately(&self, key: &str) -> bool {
        lock(&self.failed)
            .get(key)
            .is_some_and(|retry| Instant::now() < *retry)
    }

    /// Remembers that Jev gave no score for `key`, forgetting failures old enough to try again.
    fn remember_failure(&self, key: String) {
        let now = Instant::now();
        let mut failed = lock(&self.failed);
        failed.retain(|_, retry| now < *retry);
        failed.insert(key, now + RETRY_AFTER);
    }
}

/// What was read for a head: the repository, the head, and the base followed by the judged paths, joined with `\0`.
/// The paths are part of it because the review settings' `jev.skip` decides them: when it changes, the head is read
/// again.
type HeadId = (String, String, String);

/// One head's scores: statement -> each chunk's score, in the chunks' order; `None` for one not scored.
type Scores = HashMap<String, Vec<Option<f64>>>;

/// Each head's chunks once the worker has read its files, or the path of a file Jev can't read. Oldest dropped past
/// [`KEPT_HEADS`].
#[derive(Default)]
struct Heads {
    chunks: HashMap<HeadId, Result<Vec<Chunk>, String>>,
    /// What was scored or found in the cache for the heads in `chunks`.
    scores: HashMap<HeadId, Scores>,
    order: VecDeque<HeadId>,
}

/// The judged files.
type Files = Vec<Judged>;

/// One queued job: what [`JevJob`] asked, owned.
struct Work {
    id: HeadId,
    /// Where the diff starts.
    base: String,
    token: Token,
    /// Without duplicates.
    statements: Vec<String>,
    files: Files,
}

/// What the worker needs besides the shared state.
struct Worker {
    shared: Arc<Shared>,
    github: Arc<Github>,
    agent: ureq::Agent,
    key: String,
    url: String,
    cache_path: PathBuf,
    wake: Sender<Wake>,
}

impl JevServer {
    /// Reads the key file named in `config` once (it must be private), loads the cache, and starts the worker.
    pub fn start(config: &Config, github: Arc<Github>, wake: Sender<Wake>) -> JevServer {
        let key = match &config.jev_key_path {
            None => None,
            Some(path) => match read_key(path) {
                Ok(key) => Some(key),
                Err(why) => {
                    eprintln!("slice-merge: Jev is off: {why}");
                    None
                }
            },
        };
        let Some(key) = key else {
            return JevServer { running: None };
        };
        let cache_path = config.state_dir.join("jev-cache.json");
        let shared = Arc::new(Shared {
            cache: Mutex::new(Cache::load(&cache_path)),
            ..Shared::default()
        });
        let (work, queue) = channel();
        let worker = Worker {
            shared: shared.clone(),
            github,
            agent: github::agent(crate::SPEC.program, TIMEOUT),
            key,
            url: format!("{}/v1/systemone", config.jev_url.trim_end_matches('/')),
            cache_path,
            wake,
        };
        let spawned = std::thread::Builder::new()
            .name("jev".into())
            .spawn(move || worker.run(queue));
        match spawned {
            Ok(_) => JevServer {
                running: Some(Running { shared, work }),
            },
            Err(e) => {
                eprintln!("slice-merge: Jev is off: can't start its worker: {e}");
                JevServer { running: None }
            }
        }
    }

    /// One [`JevResult`] per statement in `job`, in order.
    pub fn results(&self, job: &JevJob) -> Vec<JevResult> {
        let every = |state: JevState| -> Vec<JevResult> {
            job.statements
                .iter()
                .map(|s| JevResult {
                    statement: s.clone(),
                    state: state.clone(),
                })
                .collect()
        };
        let Some(running) = &self.running else {
            return every(JevState::Unavailable(NOT_SET_UP.into()));
        };
        if running.shared.refused.load(Ordering::SeqCst) {
            return every(JevState::Unavailable(REFUSED.into()));
        }
        let diffs = job.patches.iter().map(|p| FileDiff {
            path: &p.path,
            previous: p.previous.as_deref(),
            patch: p.patch.as_deref(),
        });
        let files = match judged_files(diffs, job.settings) {
            Ok(files) => files,
            Err(path) => return every(JevState::Unreadable(path)),
        };
        if files.is_empty() || job.statements.is_empty() {
            return every(JevState::Scored(vec![]));
        }
        let paths: Vec<&str> = files.iter().map(|f| f.path.as_str()).collect();
        // The base too: removed lines are read there, and a retarget changes it under the same head.
        let id = (
            job.repo.to_string(),
            job.head.to_string(),
            format!("{}\0{}", job.base, paths.join("\0")),
        );
        let (known, held) = lock(&running.shared.heads).get(&id);
        // Whether the worker has something to do: files to read, or a missing score worth asking Jev for now.
        let mut ask = false;
        // Scores only the cache had: kept beside the head at once, before another head's push them out of it.
        let mut found = Scores::new();
        let results = match known {
            None => {
                ask = true;
                every(JevState::Pending)
            }
            Some(Err(path)) => return every(JevState::Unreadable(path)),
            Some(Ok(chunks)) if beyond_cache(distinct(job.statements), chunks.len()) => {
                return every(JevState::Unreadable(too_much(
                    distinct(job.statements),
                    chunks.len(),
                )));
            }
            Some(Ok(chunks)) => {
                let cache = lock(&running.shared.cache);
                job.statements
                    .iter()
                    .map(|statement| {
                        let mut scores = Some(Vec::new());
                        for (i, c) in chunks.iter().enumerate() {
                            let score = held.get(statement).and_then(|s| s[i]).or_else(|| {
                                let key = cache_key(statement, &c.text, MODEL);
                                let cached = cache.get(&key);
                                match cached {
                                    Some(_) => {
                                        found
                                            .entry(statement.clone())
                                            .or_insert_with(|| vec![None; chunks.len()])[i] = cached
                                    }
                                    None => ask |= !running.shared.failed_lately(&key),
                                }
                                cached
                            });
                            match (score, scores.as_mut()) {
                                (Some(score), Some(scores)) => scores.push(ChunkScore {
                                    chunk: c.label(),
                                    score,
                                }),
                                (Some(_), None) => {}
                                (None, _) => scores = None,
                            }
                        }
                        JevResult {
                            statement: statement.clone(),
                            state: scores.map_or(JevState::Pending, JevState::Scored),
                        }
                    })
                    .collect()
            }
        };
        if !found.is_empty() {
            lock(&running.shared.heads).keep_scores(&id, found, job.statements);
        }
        if ask {
            running.queue(job, files, id);
        }
        results
    }
}

/// How many different statements `statements` holds.
fn distinct(statements: &[String]) -> usize {
    statements.iter().collect::<HashSet<_>>().len()
}

/// Whether one head's scores, `statements` × `chunks`, are more than the cache keeps ([`cache::MAX_ENTRIES`]).
fn beyond_cache(statements: usize, chunks: usize) -> bool {
    statements.saturating_mul(chunks) > cache::MAX_ENTRIES
}

/// What a head with more scores than the cache keeps reads as, so its statements block instead of being scored.
fn too_much(statements: usize, chunks: usize) -> String {
    format!("this much changed code at once ({chunks} chunks for {statements} statements)")
}

impl Running {
    /// Hands `job` to the worker unless a job for the same head is already queued or running.
    fn queue(&self, job: &JevJob, files: Files, id: HeadId) {
        if !lock(&self.shared.busy).insert(id.clone()) {
            return;
        }
        let mut statements: Vec<String> = Vec::new();
        for s in job.statements {
            if !statements.contains(s) {
                statements.push(s.clone());
            }
        }
        let work = Work {
            id: id.clone(),
            base: job.base.to_string(),
            token: job.token.clone(),
            statements,
            files,
        };
        if self.work.send(work).is_err() {
            lock(&self.shared.busy).remove(&id);
        }
    }
}

impl Worker {
    fn run(self, queue: Receiver<Work>) {
        for work in queue {
            let news = self.work(&work);
            lock(&self.shared.busy).remove(&work.id);
            if news {
                let _ = self.wake.send(Wake::Repo(work.id.0));
            }
        }
    }

    /// Reads the head's files if they aren't known yet, scores every chunk neither held for the head nor in the cache,
    /// and keeps the head's scores beside its chunks. True when something changed that the poller should look at: files
    /// read, new scores, or the key refused. Never true for failures alone, so a failing Jev doesn't wake the poller
    /// into asking again in a loop.
    fn work(&self, work: &Work) -> bool {
        let id = work.id.clone();
        let repo = &work.id.0;
        let (known, mut held) = lock(&self.shared.heads).get(&id);
        let mut news = false;
        let chunks = match known {
            Some(Ok(chunks)) => chunks,
            Some(Err(_)) => return false,
            None => {
                let read = self.read_chunks(work);
                let chunks = match read {
                    Read::Again(why) => {
                        eprintln!("slice-merge: Jev: {repo}: {why}");
                        return false;
                    }
                    Read::Lasting(result) => result,
                };
                lock(&self.shared.heads).keep(id.clone(), chunks.clone());
                news = true;
                match chunks {
                    Ok(chunks) => chunks,
                    Err(_) => return true,
                }
            }
        };
        // The cache can't hold every score this head needs, so a restart would buy the evicted ones again.
        if beyond_cache(work.statements.len(), chunks.len()) {
            return news;
        }
        for statement in &work.statements {
            held.entry(statement.clone())
                .or_insert_with(|| vec![None; chunks.len()]);
        }
        // Scores bought since the last save.
        let mut unsaved = false;
        let mut saved = Instant::now();
        'all: for statement in &work.statements {
            let Some(scores) = held.get_mut(statement) else {
                continue;
            };
            for (i, (chunk, kept)) in chunks.iter().zip(scores).enumerate() {
                if kept.is_some() {
                    continue;
                }
                let key = cache_key(statement, &chunk.text, MODEL);
                *kept = lock(&self.shared.cache).get(&key);
                if kept.is_none() {
                    // The poller may have found it in the cache since this job started.
                    *kept = lock(&self.shared.heads).score(&id, statement, i);
                }
                if kept.is_some() || self.shared.failed_lately(&key) {
                    continue;
                }
                match self.score(statement, &chunk.text) {
                    Ok(score) => {
                        *kept = Some(score);
                        lock(&self.shared.cache).insert(key, score);
                        unsaved = true;
                        news = true;
                    }
                    Err(Failure::Refused) => {
                        eprintln!("slice-merge: {REFUSED}; Jev conditions wait until a restart");
                        self.shared.refused.store(true, Ordering::SeqCst);
                        news = true;
                        break 'all;
                    }
                    Err(Failure::Again(why) | Failure::Other(why)) => {
                        eprintln!(
                            "slice-merge: Jev couldn't score {} in {}: {why}; asking again in 10 minutes",
                            chunk.label(),
                            repo
                        );
                        self.shared.remember_failure(key);
                    }
                }
                // After a failure too: a run of timeouts must not hold back what was bought before it.
                if unsaved && saved.elapsed() >= SAVE_EVERY {
                    unsaved = !self.save();
                    saved = Instant::now();
                }
            }
        }
        lock(&self.shared.heads).keep_scores(&id, held, &work.statements);
        if unsaved {
            self.save();
        }
        news
    }

    /// Saves the cache from a copy, so the poller never waits for the disk. Whether it was saved.
    fn save(&self) -> bool {
        let cache = lock(&self.shared.cache).clone();
        let saved = cache.save(&self.cache_path);
        if let Err(e) = &saved {
            eprintln!("slice-merge: {e}");
        }
        saved.is_ok()
    }

    /// The chunks of every judged file ([`slice_core::rules::jev::read_chunks`]): a file GitHub has no text for, or a
    /// chunk too long for Jev, is lasting.
    fn read_chunks(&self, work: &Work) -> Read {
        match read_chunks(&work.files, &work.id.1, &work.base, |path, at| {
            self.text(work, path, at)
        }) {
            Ok(chunks) => Read::Lasting(chunks),
            Err(why) => Read::Again(why),
        }
    }

    /// The text of `path` at commit `at`; `None` when GitHub has no text for it there.
    fn text(&self, work: &Work, path: &str, at: &str) -> Result<Option<String>, String> {
        let repo = &work.id.0;
        let url = format!("/repos/{repo}/contents/{}?ref={}", encode(path), encode(at));
        match self.github.get(Auth::Token(&work.token), &url) {
            Ok(reply) => Ok(file_text(&reply.body)),
            Err(github::Error::Status { status: 404, .. }) => Ok(None),
            Err(e) => Err(e.to_string()),
        }
    }

    /// Jev's score for `statement` about `code`, with one more try after a timeout, a broken connection or a 5xx.
    fn score(&self, statement: &str, code: &str) -> Result<f64, Failure> {
        let body = request(statement, code);
        match self.post(&body) {
            Err(Failure::Again(_)) => self.post(&body),
            first => first,
        }
    }

    fn post(&self, body: &Value) -> Result<f64, Failure> {
        let sent = self
            .agent
            .post(&self.url)
            .header("Authorization", &format!("Bearer {}", self.key))
            .send_json(body);
        let mut response = match sent {
            Ok(response) => response,
            Err(
                e @ (ureq::Error::Timeout(_)
                | ureq::Error::Io(_)
                | ureq::Error::ConnectionFailed
                | ureq::Error::HostNotFound
                | ureq::Error::Protocol(_)),
            ) => return Err(Failure::Again(format!("couldn't reach Jev: {e}"))),
            Err(e) => return Err(Failure::Other(format!("couldn't reach Jev: {e}"))),
        };
        match response.status().as_u16() {
            200..=299 => {
                let text = response
                    .body_mut()
                    .with_config()
                    .limit(MAX_REPLY)
                    .read_to_string()
                    .map_err(|e| Failure::Again(format!("Jev's reply broke off: {e}")))?;
                answer(&text).ok_or_else(|| Failure::Other("Jev's reply held no score".into()))
            }
            401 | 403 => Err(Failure::Refused),
            s @ 500.. => Err(Failure::Again(format!("Jev answered HTTP {s}"))),
            s => Err(Failure::Other(format!("Jev answered HTTP {s}"))),
        }
    }
}

impl Heads {
    /// What was read for `id`, and the scores kept for it.
    fn get(&self, id: &HeadId) -> (Option<Result<Vec<Chunk>, String>>, Scores) {
        let scores = self.scores.get(id).cloned().unwrap_or_default();
        (self.chunks.get(id).cloned(), scores)
    }

    /// The score kept for `statement` about the head's chunk `i`.
    fn score(&self, id: &HeadId, statement: &str, i: usize) -> Option<f64> {
        self.scores.get(id)?.get(statement)?[i]
    }

    /// Adds `found` to the scores kept for `id`, unless the head was dropped. Statements not in `asked` go once the
    /// head would hold more scores than the cache.
    fn keep_scores(&mut self, id: &HeadId, found: Scores, asked: &[String]) {
        let Some(Ok(chunks)) = self.chunks.get(id) else {
            return;
        };
        let held = self.scores.entry(id.clone()).or_default();
        for (statement, scores) in found {
            let kept = held
                .entry(statement)
                .or_insert_with(|| vec![None; chunks.len()]);
            for (kept, score) in kept.iter_mut().zip(scores) {
                *kept = score.or(*kept);
            }
        }
        if beyond_cache(held.len(), chunks.len()) {
            held.retain(|statement, _| asked.contains(statement));
        }
    }

    fn keep(&mut self, id: HeadId, chunks: Result<Vec<Chunk>, String>) {
        if self.chunks.insert(id.clone(), chunks).is_none() {
            self.order.push_back(id);
        }
        while self.order.len() > KEPT_HEADS {
            if let Some(old) = self.order.pop_front() {
                self.chunks.remove(&old);
                self.scores.remove(&old);
            }
        }
    }
}

/// A head's files as the worker read them.
enum Read {
    /// A network or GitHub error: try again on the next [`JevServer::results`] call.
    Again(String),
    /// The chunks, or the path of a file GitHub didn't send the text of.
    Lasting(Result<Vec<Chunk>, String>),
}

/// Why Jev gave no score.
enum Failure {
    /// A timeout, a broken connection or a 5xx: worth one more try.
    Again(String),
    /// 401 or 403.
    Refused,
    /// Anything else.
    Other(String),
}

/// The key in `path`: a private file holding printable ASCII with no space, quote or backslash, surrounding
/// whitespace aside. The error names the file, never what it holds.
fn read_key(path: &Path) -> Result<String, String> {
    let text = crate::config::read_private(path)?;
    let key = text.trim();
    let valid = !key.is_empty()
        && key
            .bytes()
            .all(|b| b.is_ascii_graphic() && b != b'"' && b != b'\\');
    if !valid {
        return Err(format!(
            "{} doesn't hold a Typesafe API key",
            path.display()
        ));
    }
    Ok(key.to_string())
}

/// A contents API reply's file text: base64 `content`. `None` for anything else (a directory, a file too large for
/// the API).
fn file_text(body: &Value) -> Option<String> {
    if body["encoding"] != "base64" {
        return None;
    }
    let content: String = body["content"]
        .as_str()?
        .chars()
        .filter(|c| !c.is_ascii_whitespace())
        .collect();
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(content)
        .ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// `path` percent-encoded for a URL, `/` kept.
fn encode(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for b in path.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~/".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Jev's score from its reply: `answers.q0.noul`, in 0..=1.
fn answer(reply: &str) -> Option<f64> {
    let v: Value = serde_json::from_str(reply).ok()?;
    v["answers"]["q0"]["noul"]
        .as_f64()
        .filter(|p| (0.0..=1.0).contains(p))
}
