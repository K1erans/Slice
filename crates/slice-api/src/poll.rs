//! 24/7 polling loop for `slice-api`: org + repo registry sync, Day-0 baseline, per-API pause, OpenAPI structural
//! diffs + >50% circuit breaker, cached default-branch usage gating, ecosystem-exact lockfile major SDK checks,
//! prose RSS + SDK release-note queuing, durable batched auto-issues, sunset reminders, and `state.json` export.

use crate::SPEC;
use crate::cache::sync_repo_tree;
use crate::config::Config;
use crate::fetch::{
    FetchOutcome, HttpCacheMap, fetch_github_file, fetch_github_releases, fetch_url,
};
use crate::issues::{
    BatchIssue, ensure_batch_issues, list_api_bot_issues, maybe_post_sunset_reminder,
};
use crate::secrets::{self, SecretScope};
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
    ImpactReport, ImpactVerdict, NotifyLevel, Origin, RegistryFile, ResolvedApi, SdkEcosystem,
    SuspiciousDrop, TriageStatus, diff_openapi, parse_openapi, parse_registry, resolve,
    sdk_packages_for_repo, search_files,
};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

const STATE_FILE: &str = "state.json";
const API_PAUSE_FILE: &str = "api-pause.json";
const MAX_EXPORT_FEEDS_PER_REPO: usize = 200;
const MAX_RECENT_FEED_WINDOW: usize = 50;
const MAX_RECENT_RELEASE_WINDOW: usize = 30;

pub use slice_core::api_bot::{
    ApiLogEntry as LogEntry, ExportView, PendingFeedEntry, ServerWarning,
};

/// Stable 16-hex-char identifier for a `source_key`, used as the key in `held_drops` and `allow_drop_once`.
/// Because it uses only `[0-9a-f]`, it passes `valid_api_id` and can be passed safely through SSH/CLI arguments
/// while remaining unique per source URL / `git_spec`.
pub fn drop_key_id(source_key: &str) -> String {
    blake3::hash(source_key.as_bytes()).to_hex()[..16].to_string()
}

/// Per-API pause file (`api-pause.json`), complementing `pause.json` (repo & `--all`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiPause {
    pub apis: BTreeMap<String, pause::Pauser>,
}

/// Persisted state written to `state_dir/state.json` and exported to Slice over SSH via `slice-api export`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerState {
    pub http_cache: HttpCacheMap,
    /// `source_key -> CanonicalSpec` (latest accepted spec fetched from upstream).
    pub openapi_snapshots: BTreeMap<String, CanonicalSpec>,
    /// `repo|source_key -> CanonicalSpec` (per-repo processed snapshot so paused/skipped repos catch up cleanly).
    #[serde(default)]
    pub repo_snapshots: BTreeMap<String, CanonicalSpec>,
    /// `source_key -> recent RSS entries` (window kept so skipped repos catch up even on 304).
    #[serde(default)]
    pub recent_feeds: BTreeMap<String, Vec<FeedEntry>>,
    /// `source_key -> recent GitHub releases` (window kept so skipped repos catch up).
    #[serde(default)]
    pub recent_releases: BTreeMap<String, Vec<ReleaseInfo>>,
    /// `repo|source_key -> seen feed/release content hashes` (per-repo Day-0 watermark + seen entries).
    pub seen_feeds: BTreeMap<String, HashSet<String>>,
    /// `repo -> Vec<AlertRecord>`
    pub alerts: BTreeMap<String, Vec<AlertRecord>>,
    /// `repo -> Vec<PendingFeedEntry>` (prose RSS & SDK release notes waiting for quote-verified AI in Slice).
    pub pending_feeds: BTreeMap<String, Vec<PendingFeedEntry>>,
    /// `drop_key_id(source_key) -> SuspiciousDrop` held by the >50% circuit breaker.
    pub held_drops: BTreeMap<String, SuspiciousDrop>,
    /// `drop_key_id(source_key)` explicitly confirmed by the user to bypass the >50% breaker on the next poll.
    #[serde(default)]
    pub allow_drop_once: HashSet<String>,
    /// `repo -> resolved API IDs` seen on the latest poll (powers org blast radius in Slice).
    #[serde(default)]
    pub repo_apis: BTreeMap<String, Vec<String>>,
    /// `repo -> last scheduled poll timestamp` (used to honor `poll_interval_hours` in daemon mode).
    #[serde(default)]
    pub last_repo_poll: BTreeMap<String, i64>,
    /// Active non-archived repositories where the App is installed.
    #[serde(default)]
    pub installed_repos: Vec<String>,
    /// Active server warnings (partial App installs, missing/unscoped secrets, broken manifests).
    pub warnings: Vec<ServerWarning>,
    /// Last poll Unix timestamp.
    pub last_poll: Option<i64>,
}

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

/// Confirms currently held >50% OpenAPI endpoint drop(s) matching `target` (either a specific 16-hex `drop_key_id`
/// or an `api_id`). No-op when no drop is currently held so idle calls can never arm a silent bypass for future drops.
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

/// Result of fetching one upstream source once during a poll pass. Diffing & watermark advancement happen per-repo
/// so paused or transiently skipped repos never lose changes that another repo already observed.
enum PassFetch {
    OpenapiSpec(CanonicalSpec),
    OpenapiUnchanged,
    RssReady,
    SdkReady,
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

    /// Runs forever, polling on `config.interval_secs` while honoring each repository's `poll_interval_hours`.
    pub fn run(&self) -> Result<(), String> {
        loop {
            let now = crate::now();
            let err = self.poll_scheduled(now).err();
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

    /// Executes one scheduled poll pass (skipping repositories whose `poll_interval_hours` has not elapsed yet).
    pub fn poll_scheduled(&self, now: i64) -> Result<ServerState, String> {
        self.poll_inner(now, true)
    }

    /// Executes one immediate poll pass across all installations and active repositories (`slice-api poll-once`).
    pub fn poll_once(&self, now: i64) -> Result<ServerState, String> {
        self.poll_inner(now, false)
    }

    fn poll_inner(&self, now: i64, respect_schedule: bool) -> Result<ServerState, String> {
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
        let secrets_path = self.config.effective_secrets_path();
        let secrets_map = secrets::load(&secrets_path).unwrap_or_default();
        let secret_scopes = secrets::load_scopes(&secrets_path);
        let mut state = load_state(&self.config.state_dir);
        state.warnings.clear();
        state.repo_apis.clear();
        state.installed_repos.clear();
        let mut pass_fetches: HashMap<String, PassFetch> = HashMap::new();
        let mut drop_confirmed_this_pass: HashSet<String> = HashSet::new();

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

            // 1. Read optional <org>/.github registry (warn when multi-repo installation omits <org>/.github)
            let org_dot_github = format!("{}/.github", inst.account);
            let org_registry = if installed_set.contains(&org_dot_github.to_ascii_lowercase()) {
                read_registry_file(&self.github, &token, &org_dot_github)
            } else {
                if active_repos.len() > 1 {
                    state.warnings.push(ServerWarning {
                        repo: EVERY_REPO.into(),
                        api_id: None,
                        message: format!(
                            "Install Slice API Bot on `{org_dot_github}` to enable org-wide APIs."
                        ),
                    });
                }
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

                if respect_schedule
                    && let Some(&last_at) = state.last_repo_poll.get(repo)
                    && now.saturating_sub(last_at) < i64::from(resolved.poll_interval_hours) * 3600
                {
                    continue;
                }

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
                let sdk_versions = tree.sdk_versions_by_ecosystem();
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
                        tree.complete,
                        &sdk_versions,
                        existing_issues.as_deref(),
                        &secrets_map,
                        &secret_scopes,
                        &mut pass_fetches,
                        &mut drop_confirmed_this_pass,
                        &mut state,
                        now,
                    );
                }

                state.last_repo_poll.insert(repo.clone(), now);
            }
        }

        // Consume one-time drop confirmations after every subscriber repository in this pass has applied them.
        for drop_id in drop_confirmed_this_pass {
            state.allow_drop_once.remove(&drop_id);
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
        tree_complete: bool,
        sdk_versions: &BTreeMap<(SdkEcosystem, String), String>,
        existing_issues: Option<&[crate::issues::TrackedIssue]>,
        secrets_map: &BTreeMap<String, String>,
        secret_scopes: &BTreeMap<String, SecretScope>,
        pass_fetches: &mut HashMap<String, PassFetch>,
        drop_confirmed_this_pass: &mut HashSet<String>,
        state: &mut ServerState,
        now: i64,
    ) {
        let auth_suffix = api.auth_env.as_deref().unwrap_or("");
        let mut actionable_for_issue: Vec<ApiChange> = Vec::new();
        let mut all_matches = Vec::new();

        for source in &api.sources {
            match source {
                ApiSource::Openapi(url) => {
                    let bearer = authorize_bearer(
                        repo,
                        api,
                        url,
                        secrets_map,
                        secret_scopes,
                        &mut state.warnings,
                    );
                    let key = format!("openapi:{url}:{auth_suffix}");
                    if !pass_fetches.contains_key(&key) {
                        let cached = state.http_cache.get(&key).cloned();
                        let res = match fetch_url(
                            url,
                            cached.as_ref(),
                            bearer,
                            self.config.allow_loopback,
                        ) {
                            Ok(FetchOutcome::NotModified) => PassFetch::OpenapiUnchanged,
                            Ok(FetchOutcome::Fresh { body, cache }) => match parse_openapi(&body) {
                                Ok(spec) => {
                                    state.http_cache.insert(key.clone(), cache);
                                    PassFetch::OpenapiSpec(spec)
                                }
                                Err(e) => PassFetch::Error(format!("OpenAPI ({url}): {e}")),
                            },
                            Err(e) => PassFetch::Error(e),
                        };
                        pass_fetches.insert(key.clone(), res);
                    }
                    let source_label = format!("OpenAPI ({url})");
                    self.apply_openapi_for_repo(
                        repo,
                        api,
                        &key,
                        &source_label,
                        pass_fetches.get(&key),
                        tree_files,
                        tree_complete,
                        drop_confirmed_this_pass,
                        state,
                        &mut actionable_for_issue,
                        &mut all_matches,
                        now,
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
                    let source_label = format!("git_spec ({target_repo}:{})", gs.path);
                    if !pass_fetches.contains_key(&key) {
                        let res = match fetch_github_file(
                            &self.github,
                            token,
                            target_repo,
                            &gs.path,
                            gs.git_ref.as_deref(),
                        ) {
                            Ok(Some((body, _))) => match parse_openapi(&body) {
                                Ok(spec) => PassFetch::OpenapiSpec(spec),
                                Err(e) => PassFetch::Error(format!("{source_label}: {e}")),
                            },
                            Ok(None) => PassFetch::Error(format!(
                                "git_spec file `{target_repo}:{}` not found",
                                gs.path
                            )),
                            Err(e) => PassFetch::Error(e),
                        };
                        pass_fetches.insert(key.clone(), res);
                    }
                    self.apply_openapi_for_repo(
                        repo,
                        api,
                        &key,
                        &source_label,
                        pass_fetches.get(&key),
                        tree_files,
                        tree_complete,
                        drop_confirmed_this_pass,
                        state,
                        &mut actionable_for_issue,
                        &mut all_matches,
                        now,
                    );
                }
                ApiSource::ChangelogRss(url) => {
                    let bearer = authorize_bearer(
                        repo,
                        api,
                        url,
                        secrets_map,
                        secret_scopes,
                        &mut state.warnings,
                    );
                    let key = format!("rss:{url}:{auth_suffix}");
                    if !pass_fetches.contains_key(&key) {
                        let cached = state.http_cache.get(&key).cloned();
                        let res = match fetch_url(
                            url,
                            cached.as_ref(),
                            bearer,
                            self.config.allow_loopback,
                        ) {
                            Ok(FetchOutcome::NotModified) => PassFetch::RssReady,
                            Ok(FetchOutcome::Fresh { body, cache }) => {
                                state.http_cache.insert(key.clone(), cache);
                                match parse_rss_or_atom(&body) {
                                    Ok(entries) => {
                                        merge_recent_feeds(&mut state.recent_feeds, &key, entries);
                                        PassFetch::RssReady
                                    }
                                    Err(e) => PassFetch::Error(e),
                                }
                            }
                            Err(e) => PassFetch::Error(e),
                        };
                        pass_fetches.insert(key.clone(), res);
                    }
                    match pass_fetches.get(&key) {
                        Some(PassFetch::RssReady) => {
                            let repo_key = format!("{repo}|{key}");
                            let entries = state
                                .recent_feeds
                                .get(&key)
                                .cloned()
                                .unwrap_or_default();
                            if let Some(seen) = state.seen_feeds.get_mut(&repo_key) {
                                let fresh = dedupe_entries(seen, entries);
                                for entry in fresh {
                                    seen.insert(entry.content_hash.clone());
                                    // Prose RSS entries NEVER auto-file unverified issues; queue for quote-verified AI.
                                    state
                                        .pending_feeds
                                        .entry(repo.to_string())
                                        .or_default()
                                        .push(PendingFeedEntry {
                                            api_id: api.id.clone(),
                                            source_url: url.clone(),
                                            entry,
                                            fetched_at: now,
                                        });
                                }
                            } else {
                                // Per-repo Day-0 watermark.
                                let baseline: HashSet<String> =
                                    entries.into_iter().map(|e| e.content_hash).collect();
                                state.seen_feeds.insert(repo_key, baseline);
                            }
                        }
                        Some(PassFetch::Error(e)) => {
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
                    if !pass_fetches.contains_key(&key) {
                        let res = match fetch_github_releases(&self.github, token, sdk_repo) {
                            Ok((json, _)) => match parse_github_releases(&json) {
                                Ok(releases) => {
                                    merge_recent_releases(&mut state.recent_releases, &key, releases);
                                    PassFetch::SdkReady
                                }
                                Err(e) => PassFetch::Error(e),
                            },
                            Err(e) => PassFetch::Error(e),
                        };
                        pass_fetches.insert(key.clone(), res);
                    }
                    match pass_fetches.get(&key) {
                        Some(PassFetch::SdkReady) => {
                            let repo_key = format!("{repo}|{key}");
                            let releases = state
                                .recent_releases
                                .get(&key)
                                .cloned()
                                .unwrap_or_default();
                            let new_releases: Vec<ReleaseInfo> =
                                if let Some(seen) = state.seen_feeds.get_mut(&repo_key) {
                                    let fresh: Vec<_> = releases
                                        .into_iter()
                                        .filter(|r| !seen.contains(&r.content_hash))
                                        .collect();
                                    for r in &fresh {
                                        seen.insert(r.content_hash.clone());
                                    }
                                    fresh
                                } else {
                                    let baseline: HashSet<String> =
                                        releases.into_iter().map(|r| r.content_hash).collect();
                                    state.seen_feeds.insert(repo_key, baseline);
                                    Vec::new()
                                };
                            if !new_releases.is_empty() {
                                // 1. Ecosystem-exact deterministic major-version check
                                let bindings = sdk_packages_for_repo(sdk_repo);
                                if !bindings.is_empty() {
                                    for &(eco, pkg) in bindings {
                                        if let Some(installed_ver) =
                                            sdk_versions.get(&(eco, pkg.to_string()))
                                        {
                                            let bumps = check_sdk_major_bumps(
                                                &api.id,
                                                sdk_repo,
                                                pkg,
                                                installed_ver,
                                                &new_releases,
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
                                                push_unique_change(&mut actionable_for_issue, change);
                                            }
                                        }
                                    }
                                } else {
                                    // Custom non-preset sdk_releases repo: match installed package by api.id or repo name.
                                    let repo_short = sdk_repo
                                        .strip_prefix("github:")
                                        .unwrap_or(sdk_repo)
                                        .rsplit('/')
                                        .next()
                                        .unwrap_or(&api.id);
                                    for ((_, pkg), installed_ver) in sdk_versions {
                                        if pkg.eq_ignore_ascii_case(&api.id)
                                            || pkg.eq_ignore_ascii_case(repo_short)
                                        {
                                            let bumps = check_sdk_major_bumps(
                                                &api.id,
                                                sdk_repo,
                                                pkg,
                                                installed_ver,
                                                &new_releases,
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
                                                push_unique_change(&mut actionable_for_issue, change);
                                            }
                                        }
                                    }
                                }

                                // 2. Queue non-empty release notes prose for quote-verified AI review in Slice
                                for rel in &new_releases {
                                    if !rel.body.trim().is_empty() {
                                        state
                                            .pending_feeds
                                            .entry(repo.to_string())
                                            .or_default()
                                            .push(PendingFeedEntry {
                                                api_id: api.id.clone(),
                                                source_url: if rel.html_url.is_empty() {
                                                    format!(
                                                        "https://github.com/{}",
                                                        sdk_repo.strip_prefix("github:").unwrap_or(sdk_repo)
                                                    )
                                                } else {
                                                    rel.html_url.clone()
                                                },
                                                entry: FeedEntry {
                                                    id: format!("{sdk_repo}:{}", rel.tag_name),
                                                    title: format!("{} {}", api.name, rel.tag_name),
                                                    url: (!rel.html_url.is_empty()).then(|| rel.html_url.clone()),
                                                    published: rel.published_at.clone(),
                                                    body: rel.body.clone(),
                                                    content_hash: rel.content_hash.clone(),
                                                },
                                                fetched_at: now,
                                            });
                                    }
                                }
                            }
                        }
                        Some(PassFetch::Error(e)) => {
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

        // Durable retry: include any previously stored Open actionable alerts for this API that still lack an issue
        // (e.g., after a transient GitHub 500 on an earlier pass).
        if let Some(alerts) = state.alerts.get(repo) {
            for a in alerts {
                if a.change.api_id == api.id
                    && a.issue_number.is_none()
                    && matches!(a.triage, TriageStatus::Open)
                    && matches!(
                        a.impact.verdict,
                        ImpactVerdict::AffectsBreaking | ImpactVerdict::AffectsDeprecation
                    )
                {
                    push_unique_change(&mut actionable_for_issue, a.change.clone());
                }
            }
        }

        // Batched idempotent auto-issue filing with exact per-change issue linkage.
        if api.auto_issue
            && !actionable_for_issue.is_empty()
            && let Some(existing) = existing_issues
        {
            match ensure_batch_issues(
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
                Ok(links) => {
                    for link in links {
                        if let Some(alerts) = state.alerts.get_mut(repo) {
                            for a in alerts.iter_mut() {
                                if link.change_ids.iter().any(|id| id == &a.change.id) {
                                    a.issue_number = Some(link.number);
                                    if !link.url.is_empty() {
                                        a.issue_url = Some(link.url.clone());
                                    }
                                    if link.closed {
                                        a.triage = TriageStatus::Resolved { issue: link.number };
                                    }
                                }
                            }
                        }
                        if !link.closed {
                            let _ = pause::append_log(
                                &self.config.state_dir,
                                &LogEntry {
                                    at: now,
                                    repo: repo.to_string(),
                                    api_id: Some(api.id.clone()),
                                    kind: "issue".into(),
                                    message: format!(
                                        "Tracked {} change(s) in #{}",
                                        link.change_ids.len(),
                                        link.number
                                    ),
                                },
                            );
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
    fn apply_openapi_for_repo(
        &self,
        repo: &str,
        api: &ResolvedApi,
        key: &str,
        source_label: &str,
        fetch: Option<&PassFetch>,
        tree_files: &[(String, String)],
        tree_complete: bool,
        drop_confirmed_this_pass: &mut HashSet<String>,
        state: &mut ServerState,
        actionable_for_issue: &mut Vec<ApiChange>,
        all_matches: &mut Vec<slice_core::api_bot::SearchMatch>,
        now: i64,
    ) {
        let new_spec = match fetch {
            Some(PassFetch::OpenapiSpec(spec)) => spec.clone(),
            Some(PassFetch::OpenapiUnchanged) => match state.openapi_snapshots.get(key) {
                Some(latest) => latest.clone(),
                None => return,
            },
            Some(PassFetch::Error(e)) => {
                state.warnings.push(ServerWarning {
                    repo: repo.to_string(),
                    api_id: Some(api.id.clone()),
                    message: e.clone(),
                });
                return;
            }
            _ => return,
        };

        let repo_key = format!("{repo}|{key}");
        let drop_id = drop_key_id(key);

        // Day-0 baseline for this repo: record snapshot without alerting.
        let Some(old_spec) = state
            .repo_snapshots
            .get(&repo_key)
            .or_else(|| state.openapi_snapshots.get(key))
            .cloned()
        else {
            state.openapi_snapshots.insert(key.to_string(), new_spec.clone());
            state.repo_snapshots.insert(repo_key, new_spec);
            return;
        };

        if !state.repo_snapshots.contains_key(&repo_key) {
            // Migrate legacy state or initialize repo baseline when source was previously fetched.
            state.repo_snapshots.insert(repo_key.clone(), old_spec.clone());
        }

        if old_spec == new_spec {
            state.held_drops.remove(&drop_id);
            return;
        }

        let allow_large_drop = state.allow_drop_once.contains(&drop_id);
        match diff_openapi(&api.id, source_label, &old_spec, &new_spec, now, allow_large_drop) {
            DiffOutcome::SuspiciousDrop(drop) => {
                // Do NOT cache the truncated spec's ETag or overwrite openapi_snapshots, so confirm-drop fetches
                // fresh and other repos are never poisoned by a truncated response.
                state.http_cache.remove(key);
                state.held_drops.insert(drop_id, drop.clone());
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
            }
            DiffOutcome::Changes(changes) => {
                if allow_large_drop {
                    drop_confirmed_this_pass.insert(drop_id.clone());
                }
                state.held_drops.remove(&drop_id);
                state.openapi_snapshots.insert(key.to_string(), new_spec.clone());
                state.repo_snapshots.insert(repo_key, new_spec);

                for change in changes {
                    if !matches_notify(api.notify, change.kind) {
                        continue;
                    }
                    let hits = search_files(tree_files, &change.targets, &api.scope);
                    if hits.is_empty() {
                        if tree_complete {
                            record_alert(
                                state,
                                repo,
                                change,
                                ImpactVerdict::NotUsedHere,
                                Vec::new(),
                                "No matching endpoint or symbol found in default branch.",
                            );
                        } else {
                            record_alert(
                                state,
                                repo,
                                change,
                                ImpactVerdict::NeedsCheck,
                                Vec::new(),
                                "Repository tree cache is partial (>300 files or download error); verify usage in Slice.",
                            );
                        }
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
                            push_unique_change(actionable_for_issue, change);
                        }
                    }
                }
            }
        }
    }
}

/// Enforces host/repo secret scoping so a repository writer can never exfiltrate another API's server secret by
/// pointing `auth_env` at an attacker-controlled HTTPS URL.
fn authorize_bearer<'a>(
    repo: &str,
    api: &ResolvedApi,
    url: &str,
    secrets_map: &'a BTreeMap<String, String>,
    scopes: &BTreeMap<String, SecretScope>,
    warnings: &mut Vec<ServerWarning>,
) -> Option<&'a str> {
    let env_name = api.auth_env.as_deref()?;
    let Some(tok) = secrets_map.get(env_name) else {
        warnings.push(ServerWarning {
            repo: repo.to_string(),
            api_id: Some(api.id.clone()),
            message: format!(
                "Missing secret `{env_name}` on server for `{}` (run `slice-api secret set {env_name} --host <host>`).",
                api.id
            ),
        });
        return None;
    };
    let target_host = url_authority(url);
    match scopes.get(env_name) {
        Some(scope) => {
            if let Some(allowed_repo) = &scope.repo
                && !allowed_repo.eq_ignore_ascii_case(repo)
            {
                warnings.push(ServerWarning {
                    repo: repo.to_string(),
                    api_id: Some(api.id.clone()),
                    message: format!(
                        "Refused to send secret `{env_name}` for `{repo}` (secret is scoped to `{allowed_repo}`)."
                    ),
                });
                return None;
            }
            if let Some(allowed_host) = &scope.host
                && !allowed_host.eq_ignore_ascii_case(&target_host)
            {
                warnings.push(ServerWarning {
                    repo: repo.to_string(),
                    api_id: Some(api.id.clone()),
                    message: format!(
                        "Refused to send secret `{env_name}` to `{target_host}` (secret is scoped to `{allowed_host}`)."
                    ),
                });
                return None;
            }
            if scope.host.is_none() && api.origin != Origin::Org {
                warnings.push(ServerWarning {
                    repo: repo.to_string(),
                    api_id: Some(api.id.clone()),
                    message: format!(
                        "Refused to send unscoped secret `{env_name}` from repo manifest `{repo}` (bind with `--host {target_host}`)."
                    ),
                });
                return None;
            }
        }
        None if api.origin != Origin::Org => {
            warnings.push(ServerWarning {
                repo: repo.to_string(),
                api_id: Some(api.id.clone()),
                message: format!(
                    "Refused to send unscoped secret `{env_name}` from repo manifest `{repo}` (bind with `--host {target_host}`)."
                ),
            });
            return None;
        }
        None => {}
    }
    Some(tok.as_str())
}

fn url_authority(url: &str) -> String {
    url.split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(url)
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase()
}

fn merge_recent_feeds(map: &mut BTreeMap<String, Vec<FeedEntry>>, key: &str, entries: Vec<FeedEntry>) {
    let list = map.entry(key.to_string()).or_default();
    for entry in entries {
        if !list.iter().any(|e| e.content_hash == entry.content_hash) {
            list.push(entry);
        }
    }
    if list.len() > MAX_RECENT_FEED_WINDOW {
        let drop = list.len() - MAX_RECENT_FEED_WINDOW;
        list.drain(0..drop);
    }
}

fn merge_recent_releases(
    map: &mut BTreeMap<String, Vec<ReleaseInfo>>,
    key: &str,
    releases: Vec<ReleaseInfo>,
) {
    let list = map.entry(key.to_string()).or_default();
    for rel in releases {
        if !list.iter().any(|r| r.content_hash == rel.content_hash) {
            list.push(rel);
        }
    }
    if list.len() > MAX_RECENT_RELEASE_WINDOW {
        let drop = list.len() - MAX_RECENT_RELEASE_WINDOW;
        list.drain(0..drop);
    }
}

fn push_unique_change(list: &mut Vec<ApiChange>, change: ApiChange) {
    if !list.iter().any(|c| c.id == change.id) {
        list.push(change);
    }
}

fn read_registry_file(
    github: &Github,
    token: &slice_app_kit::github::Token,
    repo: &str,
) -> RegistryFile {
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
            matches!(
                kind,
                ChangeKind::Breaking | ChangeKind::Deprecation | ChangeKind::Behavior
            )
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
