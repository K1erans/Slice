//! 24/7 polling loop for `slice-api`: org + repo registry sync, Day-0 baseline, per-API pause, OpenAPI structural
//! diffs + >50% circuit breaker, cached default-branch usage gating, lockfile major SDK checks, prose RSS queuing,
//! batched auto-issues, sunset reminders, and `state.json` export for Slice.

use crate::SPEC;
use crate::cache::sync_repo_tree;
use crate::config::Config;
use crate::fetch::{
    FetchOutcome, HttpCacheMap, fetch_github_file, fetch_github_releases, fetch_url,
};
use crate::issues::{
    BatchIssue, IssueOutcome, ensure_batch_issue, list_api_bot_issues, maybe_post_sunset_reminder,
};
use crate::secrets;
use serde::{Deserialize, Serialize};
use slice_app_kit::auth::{AppKey, Apps};
use slice_app_kit::fs::{create_dir, replace};
use slice_app_kit::github::Github;
use slice_app_kit::pause::{self, EVERY_REPO};
use slice_app_kit::status::{self, PollRecord};
use slice_core::api_bot::feeds::{
    FeedEntry, ReleaseInfo, check_sdk_major_bumps, dedupe_entries, parse_github_releases,
    parse_rss_or_atom,
};
use slice_core::api_bot::{
    APIS_PATH, AlertRecord, ApiChange, ApiSource, CallSite, CanonicalSpec, ChangeKind, DiffOutcome,
    ImpactReport, ImpactVerdict, NotifyLevel, Origin, RegistryFile, ResolvedApi, SuspiciousDrop,
    TriageStatus, diff_openapi, parse_openapi, parse_registry, resolve, search_files,
};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

const STATE_FILE: &str = "state.json";
const API_PAUSE_FILE: &str = "api-pause.json";

/// One entry in `slice-api`'s JSON-lines log.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogEntry {
    pub at: i64,
    pub repo: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_id: Option<String>,
    pub kind: String,
    pub message: String,
}

/// Per-API pause file (`api-pause.json`), complementing `pause.json` (repo & `--all`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiPause {
    pub apis: BTreeMap<String, pause::Pauser>,
}

/// One pending prose RSS entry fetched 24/7 by `slice-api` and waiting for quote-verified AI review in Slice.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingFeedEntry {
    pub api_id: String,
    pub source_url: String,
    pub entry: FeedEntry,
    pub fetched_at: i64,
}

/// One diagnostic warning surfaced in Slice's API Bot status strip (missing `<org>/.github`, unreachable `git_spec`,
/// missing `auth_env` secret, broken manifest, etc.).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerWarning {
    pub repo: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_id: Option<String>,
    pub message: String,
}

/// Persisted state written to `state_dir/state.json` and exported to Slice over SSH via `slice-api export`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerState {
    pub http_cache: HttpCacheMap,
    /// `source_key -> CanonicalSpec` (Day-0 baseline + latest snapshot).
    pub openapi_snapshots: BTreeMap<String, CanonicalSpec>,
    /// `source_key -> seen feed entry hashes` (Day-0 watermark + seen entries).
    pub seen_feeds: BTreeMap<String, HashSet<String>>,
    /// `repo -> Vec<AlertRecord>`
    pub alerts: BTreeMap<String, Vec<AlertRecord>>,
    /// `repo -> Vec<PendingFeedEntry>` (prose RSS waiting for desktop AI extraction).
    pub pending_feeds: BTreeMap<String, Vec<PendingFeedEntry>>,
    /// `source_key -> SuspiciousDrop` held by the >50% circuit breaker (keyed by source so two repos using the
    /// same `api_id` for different URLs never clobber each other's held drop).
    pub held_drops: BTreeMap<String, SuspiciousDrop>,
    /// Source keys explicitly confirmed by the user to bypass the >50% drop circuit breaker on the next poll.
    #[serde(default)]
    pub allow_drop_once: HashSet<String>,
    /// `repo -> resolved API IDs` seen on the latest poll (powers org blast radius in Slice).
    #[serde(default)]
    pub repo_apis: BTreeMap<String, Vec<String>>,
    /// Active non-archived repositories where the App is installed.
    #[serde(default)]
    pub installed_repos: Vec<String>,
    /// Active server warnings (partial App installs, missing secrets, broken manifests).
    pub warnings: Vec<ServerWarning>,
    /// Last poll Unix timestamp.
    pub last_poll: Option<i64>,
}

/// Lightweight view of [`ServerState`] printed by `slice-api export` and `slice-api poll-once` over SSH.
/// Omits raw `openapi_snapshots`, `http_cache`, and `seen_feeds` so stdout stays small even with huge specs.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportView {
    pub alerts: BTreeMap<String, Vec<AlertRecord>>,
    pub pending_feeds: BTreeMap<String, Vec<PendingFeedEntry>>,
    pub held_drops: BTreeMap<String, SuspiciousDrop>,
    #[serde(default)]
    pub allow_drop_once: HashSet<String>,
    #[serde(default)]
    pub repo_apis: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    pub installed_repos: Vec<String>,
    #[serde(default)]
    pub paused_apis: Vec<String>,
    pub warnings: Vec<ServerWarning>,
    pub last_poll: Option<i64>,
}

const MAX_EXPORT_FEEDS_PER_REPO: usize = 200;

impl ServerState {
    pub fn to_export_view(&self, paused_apis: Vec<String>) -> ExportView {
        let pending_feeds = self
            .pending_feeds
            .iter()
            .map(|(repo, list)| {
                let start = list.len().saturating_sub(MAX_EXPORT_FEEDS_PER_REPO);
                (repo.clone(), list[start..].to_vec())
            })
            .collect();
        ExportView {
            alerts: self.alerts.clone(),
            pending_feeds,
            held_drops: self.held_drops.clone(),
            allow_drop_once: self.allow_drop_once.clone(),
            repo_apis: self.repo_apis.clone(),
            installed_repos: self.installed_repos.clone(),
            paused_apis,
            warnings: self.warnings.clone(),
            last_poll: self.last_poll,
        }
    }
}

/// Builds an [`ExportView`] directly from `state_dir` (including currently paused API IDs).
pub fn export_view(state_dir: &Path) -> ExportView {
    let state = load_state(state_dir);
    let paused = read_api_pause(state_dir)
        .map(|p| p.apis.into_keys().collect())
        .unwrap_or_default();
    state.to_export_view(paused)
}

/// Confirms currently held >50% OpenAPI endpoint drop(s) matching `target` (either a specific `source_key` or an
/// `api_id`). No-op when no drop is currently held so idle calls can never arm a silent bypass for future drops.
pub fn confirm_drop(state_dir: &Path, target: &str) -> Result<(), String> {
    let _lock = lock_state(state_dir)?;
    let mut state = load_state(state_dir);
    let matching_keys: Vec<String> = state
        .held_drops
        .iter()
        .filter(|(k, d)| k.as_str() == target || d.api_id.eq_ignore_ascii_case(target))
        .map(|(k, _)| k.clone())
        .collect();
    if matching_keys.is_empty() {
        return Ok(());
    }
    for key in matching_keys {
        state.held_drops.remove(&key);
        state.allow_drop_once.insert(key);
    }
    save_state(state_dir, &state)
}

/// Result of fetching & diffing one upstream source once during a single poll pass so multiple repos in the same
/// org see identical diffs/entries without clobbering ETag caches or snapshots.
enum PassSource {
    BaselineOrNoChange,
    OpenapiChanges(Vec<ApiChange>),
    SuspiciousDrop,
    RssEntries(Vec<FeedEntry>),
    SdkReleases(Vec<ReleaseInfo>),
    Error(String),
}

/// Reads `api-pause.json`.
pub fn read_api_pause(state_dir: &Path) -> Result<ApiPause, String> {
    let path = state_dir.join(API_PAUSE_FILE);
    match std::fs::read_to_string(&path) {
        Ok(text) => serde_json::from_str(&text)
            .map_err(|e| format!("Invalid {}: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(ApiPause::default()),
        Err(e) => Err(format!("Can't read {}: {e}", path.display())),
    }
}

/// Dedicated advisory lock for `state.json` (separate from `slice_app_kit::fs::lock`, which `pause::append_log`
/// acquires inside a poll pass, preventing same-thread self-deadlock).
fn lock_state(state_dir: &Path) -> Result<std::fs::File, String> {
    create_dir(state_dir).map_err(|e| format!("Can't create {}: {e}", state_dir.display()))?;
    let path = state_dir.join("state.lock");
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&path)
        .map_err(|e| format!("Can't open {}: {e}", path.display()))?;
    file.lock()
        .map_err(|e| format!("Can't lock {}: {e}", path.display()))?;
    Ok(file)
}

/// Pauses one API ID across the server (`slice-api pause --api <id>`).
pub fn pause_api(state_dir: &Path, api_id: &str, by: &str, now: i64) -> Result<(), String> {
    let _lock = lock_state(state_dir)?;
    let mut ap = read_api_pause(state_dir)?;
    ap.apis.insert(
        api_id.to_ascii_lowercase(),
        pause::Pauser {
            by: by.to_string(),
            at: now,
            keep_updating_branches: false,
        },
    );
    let text = serde_json::to_string_pretty(&ap).map_err(|e| e.to_string())?;
    create_dir(state_dir)
        .and_then(|()| replace(&state_dir.join(API_PAUSE_FILE), text.as_bytes()))
        .map_err(|e| format!("Can't write {API_PAUSE_FILE}: {e}"))
}

/// Resumes one paused API ID (`slice-api resume --api <id>`).
pub fn resume_api(state_dir: &Path, api_id: &str) -> Result<(), String> {
    let _lock = lock_state(state_dir)?;
    let mut ap = read_api_pause(state_dir)?;
    ap.apis.remove(&api_id.to_ascii_lowercase());
    let text = serde_json::to_string_pretty(&ap).map_err(|e| e.to_string())?;
    create_dir(state_dir)
        .and_then(|()| replace(&state_dir.join(API_PAUSE_FILE), text.as_bytes()))
        .map_err(|e| format!("Can't write {API_PAUSE_FILE}: {e}"))
}

/// Loads `state_dir/state.json` (empty default when absent).
pub fn load_state(state_dir: &Path) -> ServerState {
    let path = state_dir.join(STATE_FILE);
    std::fs::read_to_string(&path)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

/// Saves `state_dir/state.json` atomically mode `0600`.
pub fn save_state(state_dir: &Path, state: &ServerState) -> Result<(), String> {
    let text = serde_json::to_vec(state).map_err(|e| e.to_string())?;
    create_dir(state_dir)
        .and_then(|()| replace(&state_dir.join(STATE_FILE), &text))
        .map_err(|e| format!("Can't save state: {e}"))
}

/// 24/7 API Bot poller.
pub struct Poller {
    config: Config,
    github: Arc<Github>,
    apps: Apps,
}

impl Poller {
    pub fn new(config: Config) -> Result<Poller, String> {
        let key = AppKey::load(&config.key_path)?;
        let github = Arc::new(Github::with_user_agent(&config.api_url, SPEC.program));
        let apps = Apps::new(config.app_id, key, github.clone());
        Ok(Poller {
            config,
            github,
            apps,
        })
    }

    /// Runs forever, polling every `config.interval_secs`.
    pub fn run(&self) -> Result<(), String> {
        loop {
            let now = crate::now();
            let err = self.poll_once(now).err();
            let _ = status::record_poll(
                &self.config.state_dir,
                &PollRecord {
                    at: crate::now(),
                    error: err,
                },
            );
            std::thread::sleep(Duration::from_secs(self.config.interval_secs));
        }
    }

    /// Executes one full poll pass across all installations and non-archived repositories.
    pub fn poll_once(&self, now: i64) -> Result<ServerState, String> {
        let _lock = lock_state(&self.config.state_dir)?;
        let repo_pause = pause::read_pause(&SPEC, &self.config.state_dir).unwrap_or_else(|_| {
            pause::Pause {
                all: Some(pause::Pauser {
                    by: status::UNREADABLE_PAUSE.into(),
                    at: now,
                    keep_updating_branches: false,
                }),
                ..Default::default()
            }
        });
        let api_pause = match read_api_pause(&self.config.state_dir) {
            Ok(ap) => ap,
            Err(e) => {
                // Fail closed if api-pause.json is unreadable so paused APIs never silently unpause.
                let mut state = load_state(&self.config.state_dir);
                state.warnings.push(ServerWarning {
                    repo: EVERY_REPO.into(),
                    api_id: None,
                    message: format!("Paused polling: {e}"),
                });
                state.last_poll = Some(now);
                save_state(&self.config.state_dir, &state)?;
                return Ok(state);
            }
        };
        let secrets_map = secrets::load(&self.config.effective_secrets_path()).unwrap_or_default();
        let mut state = load_state(&self.config.state_dir);
        state.warnings.clear();
        state.repo_apis.clear();
        state.installed_repos.clear();
        let mut pass_sources: HashMap<String, PassSource> = HashMap::new();

        if repo_pause.all.is_some() {
            state.last_poll = Some(now);
            save_state(&self.config.state_dir, &state)?;
            return Ok(state);
        }

        let installations = self
            .apps
            .installations(now)
            .map_err(|e| format!("Can't list installations: {e}"))?;

        for inst in installations {
            let token = self
                .apps
                .token(inst.id, now)
                .map_err(|e| format!("Can't get token for {}: {e}", inst.account))?;
            let repos = self
                .apps
                .repos(inst.id, now)
                .map_err(|e| format!("Can't list repos for {}: {e}", inst.account))?;
            let active_repos: Vec<String> = repos
                .into_iter()
                .filter(|r| !r.archived)
                .map(|r| r.full_name)
                .collect();
            state.installed_repos.extend(active_repos.iter().cloned());
            let installed_set: HashSet<String> = active_repos
                .iter()
                .map(|r| r.to_ascii_lowercase())
                .collect();

            // 1. Read optional <org>/.github registry
            let org_dot_github = format!("{}/.github", inst.account);
            let org_registry = if installed_set.contains(&org_dot_github.to_ascii_lowercase()) {
                read_registry_file(&self.github, &token, &org_dot_github)
            } else {
                RegistryFile::Missing
            };

            // 2. Poll each active repository (skip <org>/.github itself as a code target)
            for repo in &active_repos {
                if repo.eq_ignore_ascii_case(&org_dot_github) {
                    continue;
                }
                if repo_pause.for_repo(repo).is_some() {
                    continue;
                }

                let repo_registry = read_registry_file(&self.github, &token, repo);
                let resolved = resolve(&org_registry, &repo_registry, repo, Origin::Repo);
                for w in resolved.warnings {
                    state.warnings.push(ServerWarning {
                        repo: repo.clone(),
                        api_id: None,
                        message: format!("{}: {}", w.file, w.message),
                    });
                }
                if resolved.apis.is_empty() {
                    continue;
                }
                state.repo_apis.insert(
                    repo.clone(),
                    resolved.apis.iter().map(|a| a.id.clone()).collect(),
                );

                // Sync cached default-branch tree (refreshed only when HEAD SHA changes)
                let tree = match sync_repo_tree(&self.config.state_dir, &self.github, &token, repo)
                {
                    Ok(t) => t,
                    Err(e) => {
                        state.warnings.push(ServerWarning {
                            repo: repo.clone(),
                            api_id: None,
                            message: e,
                        });
                        continue;
                    }
                };
                let sdk_versions = tree.sdk_versions();
                let existing_issues = match list_api_bot_issues(&self.github, &token, repo) {
                    Ok(list) => Some(list),
                    Err(e) => {
                        state.warnings.push(ServerWarning {
                            repo: repo.clone(),
                            api_id: None,
                            message: format!("Skipped auto-issue filing on this pass: {e}"),
                        });
                        None
                    }
                };

                // Sync closed GitHub issues back into stored alert triage state
                if let (Some(existing), Some(repo_alerts)) =
                    (existing_issues.as_deref(), state.alerts.get_mut(repo))
                {
                    for alert in repo_alerts.iter_mut() {
                        if let Some(num) = alert.issue_number
                            && existing
                                .iter()
                                .any(|i| i.number == num && i.state == "closed")
                        {
                            alert.triage = TriageStatus::Resolved { issue: num };
                        }
                    }
                }

                // Check sunset reminders on still-open auto-filed issues
                if let (Some(existing), Some(repo_alerts)) =
                    (existing_issues.as_deref(), state.alerts.get(repo))
                {
                    for alert in repo_alerts {
                        if let (Some(num), Some(sunset), TriageStatus::Open) = (
                            alert.issue_number,
                            alert.change.sunset_date.as_deref(),
                            &alert.triage,
                        ) && existing
                            .iter()
                            .any(|i| i.number == num && i.state == "open")
                        {
                            let _ = maybe_post_sunset_reminder(
                                &self.github,
                                &token,
                                repo,
                                num,
                                &alert.change.api_id,
                                sunset,
                                now,
                            );
                        }
                    }
                }

                for api in &resolved.apis {
                    if api_pause.apis.contains_key(&api.id.to_ascii_lowercase()) {
                        continue;
                    }
                    self.poll_api_for_repo(
                        &token,
                        repo,
                        api,
                        &installed_set,
                        &tree.files,
                        &sdk_versions,
                        existing_issues.as_deref(),
                        &secrets_map,
                        &mut pass_sources,
                        &mut state,
                        now,
                    );
                }
            }
        }

        state.last_poll = Some(now);
        save_state(&self.config.state_dir, &state)?;
        Ok(state)
    }

    #[allow(clippy::too_many_arguments)]
    fn poll_api_for_repo(
        &self,
        token: &slice_app_kit::github::Token,
        repo: &str,
        api: &ResolvedApi,
        installed_repos: &HashSet<String>,
        tree_files: &[(String, String)],
        sdk_versions: &BTreeMap<String, String>,
        existing_issues: Option<&[crate::issues::TrackedIssue]>,
        secrets_map: &BTreeMap<String, String>,
        pass_sources: &mut HashMap<String, PassSource>,
        state: &mut ServerState,
        now: i64,
    ) {
        let bearer = match &api.auth_env {
            Some(env_name) => match secrets_map.get(env_name) {
                Some(tok) => Some(tok.as_str()),
                None => {
                    state.warnings.push(ServerWarning {
                        repo: repo.to_string(),
                        api_id: Some(api.id.clone()),
                        message: format!(
                            "Missing secret `{env_name}` on server for `{}` (run `slice-api secret set {env_name}`).",
                            api.id
                        ),
                    });
                    None
                }
            },
            None => None,
        };
        let auth_suffix = api.auth_env.as_deref().unwrap_or("");

        let mut actionable_for_issue: Vec<ApiChange> = Vec::new();
        let mut all_matches = Vec::new();

        for source in &api.sources {
            match source {
                ApiSource::Openapi(url) => {
                    let key = format!("openapi:{url}:{auth_suffix}");
                    if !pass_sources.contains_key(&key) {
                        let cached = state.http_cache.get(&key).cloned();
                        let res = match fetch_url(url, cached.as_ref(), bearer, self.config.allow_loopback) {
                            Ok(FetchOutcome::NotModified) => PassSource::BaselineOrNoChange,
                            Ok(FetchOutcome::Fresh { body, cache }) => {
                                let out = self.diff_openapi_once(repo, api, &key, "OpenAPI", &body, state, now);
                                // Do NOT cache the truncated spec's ETag on SuspiciousDrop, or confirm-drop
                                // would get 304 Not Modified on the next poll and deadlock!
                                if matches!(out, PassSource::SuspiciousDrop) {
                                    state.http_cache.remove(&key);
                                } else {
                                    state.http_cache.insert(key.clone(), cache);
                                }
                                out
                            }
                            Err(e) => PassSource::Error(e),
                        };
                        pass_sources.insert(key.clone(), res);
                    }
                    self.apply_openapi_pass_result(
                        repo,
                        api,
                        pass_sources.get(&key),
                        tree_files,
                        state,
                        &mut actionable_for_issue,
                        &mut all_matches,
                    );
                }
                ApiSource::GitSpec(gs) => {
                    let target_repo = gs.repo.as_deref().unwrap_or(repo);
                    if !installed_repos.contains(&target_repo.to_ascii_lowercase()) {
                        state.warnings.push(ServerWarning {
                            repo: repo.to_string(),
                            api_id: Some(api.id.clone()),
                            message: format!(
                                "Can't read git_spec `{target_repo}:{}`: install Slice API Bot on `{target_repo}`.",
                                gs.path
                            ),
                        });
                        continue;
                    }
                    let key = format!(
                        "git_spec:{target_repo}:{}:{}",
                        gs.path,
                        gs.git_ref.as_deref().unwrap_or("")
                    );
                    if !pass_sources.contains_key(&key) {
                        let res = match fetch_github_file(
                            &self.github,
                            token,
                            target_repo,
                            &gs.path,
                            gs.git_ref.as_deref(),
                        ) {
                            Ok(Some((body, _))) => self.diff_openapi_once(
                                repo,
                                api,
                                &key,
                                &format!("git_spec ({target_repo}:{})", gs.path),
                                &body,
                                state,
                                now,
                            ),
                            Ok(None) => PassSource::Error(format!(
                                "git_spec file `{target_repo}:{}` not found",
                                gs.path
                            )),
                            Err(e) => PassSource::Error(e),
                        };
                        pass_sources.insert(key.clone(), res);
                    }
                    self.apply_openapi_pass_result(
                        repo,
                        api,
                        pass_sources.get(&key),
                        tree_files,
                        state,
                        &mut actionable_for_issue,
                        &mut all_matches,
                    );
                }
                ApiSource::ChangelogRss(url) => {
                    let key = format!("rss:{url}:{auth_suffix}");
                    if !pass_sources.contains_key(&key) {
                        let cached = state.http_cache.get(&key).cloned();
                        let res = match fetch_url(url, cached.as_ref(), bearer, self.config.allow_loopback) {
                            Ok(FetchOutcome::NotModified) => PassSource::BaselineOrNoChange,
                            Ok(FetchOutcome::Fresh { body, cache }) => {
                                state.http_cache.insert(key.clone(), cache);
                                match parse_rss_or_atom(&body) {
                                    Ok(entries) => {
                                        if let Some(seen) = state.seen_feeds.get_mut(&key) {
                                            let fresh = dedupe_entries(seen, entries);
                                            for e in &fresh {
                                                seen.insert(e.content_hash.clone());
                                            }
                                            PassSource::RssEntries(fresh)
                                        } else {
                                            let baseline: HashSet<String> =
                                                entries.into_iter().map(|e| e.content_hash).collect();
                                            state.seen_feeds.insert(key.clone(), baseline);
                                            PassSource::BaselineOrNoChange
                                        }
                                    }
                                    Err(e) => PassSource::Error(e),
                                }
                            }
                            Err(e) => PassSource::Error(e),
                        };
                        pass_sources.insert(key.clone(), res);
                    }
                    match pass_sources.get(&key) {
                        Some(PassSource::RssEntries(entries)) => {
                            for entry in entries {
                                // Prose RSS entries NEVER auto-file unverified issues; queue for quote-verified AI in Slice.
                                state
                                    .pending_feeds
                                    .entry(repo.to_string())
                                    .or_default()
                                    .push(PendingFeedEntry {
                                        api_id: api.id.clone(),
                                        source_url: url.clone(),
                                        entry: entry.clone(),
                                        fetched_at: now,
                                    });
                            }
                        }
                        Some(PassSource::Error(e)) => {
                            state.warnings.push(ServerWarning {
                                repo: repo.to_string(),
                                api_id: Some(api.id.clone()),
                                message: e.clone(),
                            });
                        }
                        _ => {}
                    }
                }
                ApiSource::SdkReleases(sdk_repo) => {
                    let key = format!("sdk:{sdk_repo}");
                    if !pass_sources.contains_key(&key) {
                        let res = match fetch_github_releases(&self.github, token, sdk_repo) {
                            Ok((json, _)) => match parse_github_releases(&json) {
                                Ok(releases) => {
                                    if let Some(seen) = state.seen_feeds.get_mut(&key) {
                                        let new_releases: Vec<_> = releases
                                            .into_iter()
                                            .filter(|r| !seen.contains(&r.content_hash))
                                            .collect();
                                        for r in &new_releases {
                                            seen.insert(r.content_hash.clone());
                                        }
                                        PassSource::SdkReleases(new_releases)
                                    } else {
                                        let baseline: HashSet<String> = releases
                                            .into_iter()
                                            .map(|r| r.content_hash)
                                            .collect();
                                        state.seen_feeds.insert(key.clone(), baseline);
                                        PassSource::BaselineOrNoChange
                                    }
                                }
                                Err(e) => PassSource::Error(e),
                            },
                            Err(e) => PassSource::Error(e),
                        };
                        pass_sources.insert(key.clone(), res);
                    }
                    match pass_sources.get(&key) {
                        Some(PassSource::SdkReleases(new_releases)) if !new_releases.is_empty() => {
                            let candidate_pkgs: Vec<&str> = api
                                .preset
                                .as_deref()
                                .and_then(slice_core::api_bot::find_preset)
                                .map(|p| p.packages.to_vec())
                                .unwrap_or_else(|| vec![api.id.as_str()]);
                            for pkg in candidate_pkgs {
                                if let Some(installed_ver) = sdk_versions.get(pkg) {
                                    let bumps = check_sdk_major_bumps(
                                        &api.id,
                                        sdk_repo,
                                        pkg,
                                        installed_ver,
                                        new_releases,
                                        now,
                                    );
                                    for change in bumps {
                                        record_alert(
                                            state,
                                            repo,
                                            change.clone(),
                                            ImpactVerdict::AffectsBreaking,
                                            Vec::new(),
                                            "Lockfile pins an older SDK major version.",
                                        );
                                        actionable_for_issue.push(change);
                                    }
                                }
                            }
                        }
                        Some(PassSource::Error(e)) => {
                            state.warnings.push(ServerWarning {
                                repo: repo.to_string(),
                                api_id: Some(api.id.clone()),
                                message: e.clone(),
                            });
                        }
                        _ => {}
                    }
                }
            }
        }

        // Batched idempotent auto-issue filing (high-precision deterministic matches only; skipped if existing issues
        // couldn't be listed on this pass so transient GitHub errors never create duplicates).
        if api.auto_issue
            && !actionable_for_issue.is_empty()
            && let Some(existing) = existing_issues
        {
            match ensure_batch_issue(
                &self.github,
                token,
                &BatchIssue {
                    repo,
                    api_name: &api.name,
                    api_id: &api.id,
                    changes: &actionable_for_issue,
                    matches: &all_matches,
                    existing,
                },
            ) {
                Ok(IssueOutcome::Created { number, url })
                | Ok(IssueOutcome::AlreadyOpen { number, url }) => {
                    if let Some(alerts) = state.alerts.get_mut(repo) {
                        for a in alerts.iter_mut() {
                            if actionable_for_issue.iter().any(|c| c.id == a.change.id) {
                                a.issue_number = Some(number);
                                a.issue_url = Some(url.clone());
                            }
                        }
                    }
                    let _ = pause::append_log(
                        &self.config.state_dir,
                        &LogEntry {
                            at: now,
                            repo: repo.to_string(),
                            api_id: Some(api.id.clone()),
                            kind: "issue".into(),
                            message: format!("Tracked {} change(s) in #{number}", actionable_for_issue.len()),
                        },
                    );
                }
                Ok(IssueOutcome::ClosedByHuman { number }) => {
                    if let Some(alerts) = state.alerts.get_mut(repo) {
                        for a in alerts.iter_mut() {
                            if actionable_for_issue.iter().any(|c| c.id == a.change.id) {
                                a.issue_number = Some(number);
                                a.triage = TriageStatus::Resolved { issue: number };
                            }
                        }
                    }
                }
                Err(e) => {
                    state.warnings.push(ServerWarning {
                        repo: repo.to_string(),
                        api_id: Some(api.id.clone()),
                        message: e,
                    });
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn diff_openapi_once(
        &self,
        repo: &str,
        api: &ResolvedApi,
        key: &str,
        source_label: &str,
        body: &str,
        state: &mut ServerState,
        now: i64,
    ) -> PassSource {
        let new_spec = match parse_openapi(body) {
            Ok(s) => s,
            Err(e) => return PassSource::Error(format!("{source_label}: {e}")),
        };
        // Day-0 baseline: first snapshot recorded without alerting.
        let Some(old_spec) = state.openapi_snapshots.get(key).cloned() else {
            state.openapi_snapshots.insert(key.to_string(), new_spec);
            return PassSource::BaselineOrNoChange;
        };
        let allow_large_drop = state.allow_drop_once.remove(key);
        match diff_openapi(&api.id, source_label, &old_spec, &new_spec, now, allow_large_drop) {
            DiffOutcome::SuspiciousDrop(drop) => {
                state.held_drops.insert(key.to_string(), drop.clone());
                let _ = pause::append_log(
                    &self.config.state_dir,
                    &LogEntry {
                        at: now,
                        repo: repo.to_string(),
                        api_id: Some(api.id.clone()),
                        kind: "suspicious_drop".into(),
                        message: drop.reason,
                    },
                );
                PassSource::SuspiciousDrop
            }
            DiffOutcome::Changes(changes) => {
                state.held_drops.remove(key);
                state.openapi_snapshots.insert(key.to_string(), new_spec);
                PassSource::OpenapiChanges(changes)
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_openapi_pass_result(
        &self,
        repo: &str,
        api: &ResolvedApi,
        result: Option<&PassSource>,
        tree_files: &[(String, String)],
        state: &mut ServerState,
        actionable_for_issue: &mut Vec<ApiChange>,
        all_matches: &mut Vec<slice_core::api_bot::SearchMatch>,
    ) {
        match result {
            Some(PassSource::OpenapiChanges(changes)) => {
                for raw in changes {
                    let mut change = raw.clone();
                    change.api_id = api.id.clone();
                    if !matches_notify(api.notify, change.kind) {
                        continue;
                    }
                    // Server-side deterministic usage gating on cached default-branch tree!
                    let hits = search_files(tree_files, &change.targets, &api.scope);
                    if hits.is_empty() {
                        record_alert(
                            state,
                            repo,
                            change,
                            ImpactVerdict::NotUsedHere,
                            Vec::new(),
                            "No matching endpoint or symbol found in default branch.",
                        );
                    } else {
                        let sites: Vec<CallSite> = hits
                            .iter()
                            .take(10)
                            .map(|h| CallSite {
                                path: h.path.clone(),
                                start_line: h.line,
                                end_line: h.line,
                                excerpt: h.text.clone(),
                            })
                            .collect();
                        let verdict = match change.kind {
                            ChangeKind::Breaking => ImpactVerdict::AffectsBreaking,
                            ChangeKind::Deprecation => ImpactVerdict::AffectsDeprecation,
                            _ => ImpactVerdict::Relevant,
                        };
                        record_alert(
                            state,
                            repo,
                            change.clone(),
                            verdict,
                            sites,
                            "Matched endpoint/symbol in cached default branch.",
                        );
                        all_matches.extend(hits);
                        if matches!(change.kind, ChangeKind::Breaking | ChangeKind::Deprecation) {
                            actionable_for_issue.push(change);
                        }
                    }
                }
            }
            Some(PassSource::Error(e)) => {
                state.warnings.push(ServerWarning {
                    repo: repo.to_string(),
                    api_id: Some(api.id.clone()),
                    message: e.clone(),
                });
            }
            _ => {}
        }
    }
}

fn read_registry_file(github: &Github, token: &slice_app_kit::github::Token, repo: &str) -> RegistryFile {
    match fetch_github_file(github, token, repo, APIS_PATH, None) {
        Ok(Some((text, _))) => match parse_registry(&text) {
            Ok(reg) => RegistryFile::Loaded(reg),
            Err(err) => RegistryFile::Broken(err),
        },
        Ok(None) | Err(_) => RegistryFile::Missing,
    }
}

fn matches_notify(notify: NotifyLevel, kind: ChangeKind) -> bool {
    match notify {
        NotifyLevel::Breaking => kind == ChangeKind::Breaking,
        NotifyLevel::BreakingAndDeprecations => {
            matches!(kind, ChangeKind::Breaking | ChangeKind::Deprecation | ChangeKind::Behavior)
        }
        NotifyLevel::All => true,
    }
}

fn record_alert(
    state: &mut ServerState,
    repo: &str,
    change: ApiChange,
    verdict: ImpactVerdict,
    call_sites: Vec<CallSite>,
    explanation: &str,
) {
    let list = state.alerts.entry(repo.to_string()).or_default();
    if list.iter().any(|a| a.change.id == change.id) {
        return;
    }
    list.push(AlertRecord {
        change,
        impact: ImpactReport {
            verdict,
            explanation: explanation.to_string(),
            call_sites,
            ai_verified: false,
        },
        issue_number: None,
        issue_url: None,
        triage: TriageStatus::Open,
    });
}

/// Logs a pause or resume event in `slice-api`'s JSONL log.
pub fn log_pause_change(
    state_dir: &Path,
    target: Option<String>,
    api_id: Option<String>,
    kind: &str,
    by: &str,
    now: i64,
) -> Result<(), String> {
    pause::append_log(
        state_dir,
        &LogEntry {
            at: now,
            repo: target.unwrap_or_else(|| EVERY_REPO.into()),
            api_id,
            kind: kind.to_string(),
            message: format!("{kind} by {by}"),
        },
    )
}

/// Reads `slice-api`'s JSONL log, optionally filtered to one repository.
pub fn read_log(state_dir: &Path, repo: Option<&str>) -> Result<Vec<String>, String> {
    pause::read_log(state_dir, |line| {
        let Ok(entry) = serde_json::from_str::<LogEntry>(line) else {
            return false;
        };
        repo.is_none_or(|r| entry.repo.eq_ignore_ascii_case(r) || entry.repo == EVERY_REPO)
    })
}
