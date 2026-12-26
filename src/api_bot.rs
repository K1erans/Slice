//! Repository-scoped API Bot state (`State.api_bot`): local + org/repo manifest resolution, alerts, pending
//! prose RSS entries, held suspicious OpenAPI drops, org blast radius, background discovery, desktop fallback
//! polling, manual snapshot drops, quote-verified AI prose extraction, hybrid `file:line` impact mapping,
//! GitHub Issue sync/actions, and "Share with repository" PR/commit flows.

pub mod ai_jobs;
pub mod fetch;
pub mod gh;
pub mod store;

use crate::api_bot::ai_jobs::{AiRunner, DefaultBranchSnapshot};
use crate::api_bot::gh::OrgRepoImpact;
use crate::api_bot::store::{PersistedState, PendingSharePr, Store};
use crate::local::Location;
use crate::merge_app::Reading;
use crate::remote::api_app::{ExportedState, PendingFeedEntry, ServerWarning};
use crate::state::{Route, State};
use slice_core::api_bot::feeds::{
    FeedEntry, check_sdk_major_bumps, dedupe_entries, parse_github_releases, parse_rss_or_atom,
};
use slice_core::api_bot::{
    AlertRecord, ApiChange, ApiEntry, ApiRegistry, ApiSource, CallSite, CanonicalSpec, ChangeKind,
    Detection, DiffOutcome, DiscoveredApi, Evidence, ImpactReport, ImpactVerdict, NotifyLevel,
    Origin, RegistryFile, ResolvedApi, ResolvedRegistry, SuspiciousDrop, TriageStatus,
    diff_openapi, discover_from_tree, installed_sdk_versions_by_ecosystem, parse_openapi, resolve,
    sdk_packages_for_repo, search_tree, to_yaml,
};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Current background task running for this repository's API Bot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Busy {
    Scanning,
    Checking,
    ExtractingProse(String),
    MappingImpact(String),
    Sharing,
    IssueAction,
}

/// Repository-scoped API Bot model, stored at `State.api_bot`.
pub struct ApiBot {
    pub repo_slug: String,
    pub local_registry: ApiRegistry,
    pub has_local_file: bool,
    pub org_registry: RegistryFile,
    pub repo_registry: RegistryFile,
    pub repo_manifest_sha: Option<String>,
    pub resolved: ResolvedRegistry,
    pub alerts: Vec<AlertRecord>,
    pub pending_feeds: Vec<PendingFeedEntry>,
    pub held_drops: BTreeMap<String, SuspiciousDrop>,
    pub server_warnings: Vec<ServerWarning>,
    pub org_blast_radius: Vec<OrgRepoImpact>,
    pub discovered: Option<Vec<DiscoveredApi>>,
    pub pending_share_pr: Option<PendingSharePr>,
    pub last_poll: Option<i64>,
    pub busy: Option<Busy>,
    pub last_error: Option<String>,
    pub last_notice: Option<String>,
    store: Option<Store>,
    persisted: PersistedState,
    desktop_catchup_done: bool,
    server_synced: bool,
    manifest_rx: Option<Receiver<Event>>,
    events: Option<Receiver<Event>>,
}

enum Event {
    ManifestsLoaded {
        org: RegistryFile,
        repo: RegistryFile,
        sha: Option<String>,
        closed_issues: Vec<u64>,
        share_pr_state: Option<String>,
    },
    Scanned(Vec<DiscoveredApi>),
    DesktopChecked(Result<DesktopPollOut, String>),
    ProseExtracted {
        feed_hash: String,
        result: Result<(Vec<ApiChange>, usize), String>,
    },
    ImpactMapped {
        change_id: String,
        result: Result<ImpactReport, String>,
    },
    IssueCreated {
        change_id: String,
        result: Result<(u64, String), String>,
    },
    IssueCommented(Result<u64, String>),
    IssueClosed {
        change_id: String,
        issue_number: u64,
        result: Result<(), String>,
    },
    Shared {
        as_pr: bool,
        shared_entries: Vec<ApiEntry>,
        result: Result<Option<PendingSharePr>, String>,
    },
    DesktopDropConfirmed {
        drop_key: String,
        api_id: String,
        result: Result<(CanonicalSpec, Vec<AlertRecord>), String>,
    },
    ManualSnapshot(Result<ManualOutcome, String>),
}

struct DesktopPollOut {
    persisted: PersistedState,
    new_alerts: usize,
    new_feeds: usize,
    warnings: Vec<ServerWarning>,
}

enum ManualOutcome {
    OpenapiBaseline {
        api_id: String,
        persisted: PersistedState,
    },
    OpenapiChanges {
        persisted: PersistedState,
        added: usize,
    },
    SuspiciousDrop(String, SuspiciousDrop, Box<CanonicalSpec>),
    ProseQueued(PendingFeedEntry),
}

/// Extracts GitHub `owner/name` from a Git remote URL (SSH or HTTPS).
pub fn parse_github_remote(remote: &str) -> Option<String> {
    let trimmed = remote.trim().trim_end_matches('/');
    let path = trimmed
        .strip_prefix("git@github.com:")
        .or_else(|| trimmed.strip_prefix("https://github.com/"))
        .or_else(|| trimmed.strip_prefix("http://github.com/"))
        .or_else(|| trimmed.strip_prefix("ssh://git@github.com/"))?;
    let clean = path.strip_suffix(".git").unwrap_or(path);
    slice_core::merge_app::RepoName::parse(clean)
        .ok()
        .map(|r| r.as_str().to_string())
}

/// Canonical GitHub `owner/name` for the open repository: connected GitHub inbox first, else parsed from the
/// checkout's Git remote, else demo workspace name (never `"Local repository/<dir>"`).
pub fn github_repo(s: &State) -> Option<String> {
    if let Some(live) = &s.github.live {
        return Some(live.repo.name.clone());
    }
    if s.is_local() {
        return s
            .local
            .target
            .as_ref()
            .and_then(|t| t.remote.as_deref())
            .and_then(parse_github_remote);
    }
    Some(s.repo().full_name())
}

/// Canonical GitHub owner login for the open repository.
pub fn github_owner(s: &State) -> Option<String> {
    github_repo(s).and_then(|r| r.split_once('/').map(|(o, _)| o.to_string()))
}

impl Default for ApiBot {
    fn default() -> Self {
        Self::demo()
    }
}

impl ApiBot {
    /// Opens API Bot for a real repository (persisted in `store` when available).
    pub fn open(store: Option<Store>, repo_slug: String) -> Self {
        let (local_registry, has_local_file, persisted, last_error) = match &store {
            Some(st) => {
                let (reg, has, err) = match st.load_local_registry() {
                    Ok(Some(r)) => (r, true, None),
                    Ok(None) => (ApiRegistry::default(), false, None),
                    Err(e) => (ApiRegistry::default(), true, Some(e)),
                };
                (reg, has, st.load_state(), err)
            }
            None => (ApiRegistry::default(), false, PersistedState::default(), None),
        };
        let mut bot = Self {
            repo_slug: repo_slug.clone(),
            local_registry,
            has_local_file,
            org_registry: RegistryFile::Missing,
            repo_registry: RegistryFile::Missing,
            repo_manifest_sha: None,
            resolved: ResolvedRegistry::default(),
            alerts: persisted.alerts.clone(),
            pending_feeds: persisted.pending_feeds.clone(),
            held_drops: persisted.held_drops.clone(),
            server_warnings: Vec::new(),
            org_blast_radius: Vec::new(),
            discovered: None,
            pending_share_pr: persisted.pending_share_pr.clone(),
            last_poll: persisted.last_desktop_poll,
            busy: None,
            last_error,
            last_notice: None,
            store,
            persisted,
            desktop_catchup_done: false,
            server_synced: false,
            manifest_rx: None,
            events: None,
        };
        bot.recompute_resolved();
        bot.org_blast_radius = gh::build_org_blast_radius(&bot.repo_slug, &bot.alerts, None);
        bot
    }

    /// Rich demo workspace state (and baseline for headless API Bot scenes).
    pub fn demo() -> Self {
        let now = unix_now();
        let stripe = ResolvedApi {
            id: "stripe".into(),
            name: "Stripe".into(),
            preset: Some("stripe".into()),
            pin: Some("2025-03-31.basil".into()),
            scope: vec!["src/billing/**".into(), "src/payments/**".into()],
            notify: NotifyLevel::BreakingAndDeprecations,
            auto_issue: true,
            sources: vec![
                ApiSource::Openapi("https://raw.githubusercontent.com/stripe/openapi/master/openapi/spec3.json".into()),
                ApiSource::SdkReleases("stripe/stripe-node".into()),
            ],
            auth_env: None,
            origin: Origin::Org,
        };
        let openai = ResolvedApi {
            id: "openai".into(),
            name: "OpenAI".into(),
            preset: Some("openai".into()),
            pin: None,
            scope: vec!["src/ai/**".into()],
            notify: NotifyLevel::BreakingAndDeprecations,
            auto_issue: true,
            sources: vec![ApiSource::SdkReleases("openai/openai-node".into())],
            auth_env: None,
            origin: Origin::Repo,
        };
        let partner = ResolvedApi {
            id: "acme-ledger".into(),
            name: "Acme Ledger".into(),
            preset: None,
            pin: Some("v2".into()),
            scope: vec!["src/ledger/**".into()],
            notify: NotifyLevel::BreakingAndDeprecations,
            auto_issue: true,
            sources: vec![ApiSource::Openapi("https://docs.acme-ledger.example/openapi.yaml".into())],
            auth_env: Some("ACME_LEDGER_DOCS_TOKEN".into()),
            origin: Origin::Local,
        };

        let alerts = vec![
            AlertRecord {
                change: ApiChange {
                    id: "demo-stripe-tokens".into(),
                    api_id: "stripe".into(),
                    source_label: "OpenAPI".into(),
                    kind: ChangeKind::Breaking,
                    summary: "Endpoint `POST /v1/tokens` removed in favor of `POST /v1/payment_methods`".into(),
                    targets: vec!["/v1/tokens".into()],
                    sunset_date: Some("2027-01-15".into()),
                    evidence: Evidence::SpecDiff {
                        before: "POST /v1/tokens (active)".into(),
                        after: "removed (410 Gone after sunset)".into(),
                    },
                    detection: Detection::Deterministic,
                    detected_at: now - 3600,
                },
                impact: ImpactReport {
                    verdict: ImpactVerdict::AffectsBreaking,
                    explanation: "Checkout card tokenization directly posts to `/v1/tokens` and parses `tok_*` IDs.".into(),
                    call_sites: vec![
                        CallSite {
                            path: "src/billing/checkout.ts".into(),
                            start_line: 84,
                            end_line: 88,
                            excerpt: "const token = await stripe.post('/v1/tokens', { card });".into(),
                        },
                        CallSite {
                            path: "src/payments/cards.ts".into(),
                            start_line: 31,
                            end_line: 34,
                            excerpt: "return client.createToken('/v1/tokens', payload);".into(),
                        },
                    ],
                    ai_verified: true,
                },
                issue_number: Some(418),
                issue_url: Some("https://github.com/acme/billing/issues/418".into()),
                triage: TriageStatus::Open,
            },
            AlertRecord {
                change: ApiChange {
                    id: "demo-stripe-sources".into(),
                    api_id: "stripe".into(),
                    source_label: "OpenAPI".into(),
                    kind: ChangeKind::Deprecation,
                    summary: "Field `source` on `POST /v1/charges` is deprecated".into(),
                    targets: vec!["/v1/charges".into(), "source".into()],
                    sunset_date: Some("2027-04-01".into()),
                    evidence: Evidence::SpecDiff {
                        before: "deprecated=false".into(),
                        after: "deprecated=true (sunset 2027-04-01)".into(),
                    },
                    detection: Detection::Deterministic,
                    detected_at: now - 7200,
                },
                impact: ImpactReport {
                    verdict: ImpactVerdict::AffectsDeprecation,
                    explanation: "Legacy invoice retry path still passes `source` when charging saved cards.".into(),
                    call_sites: vec![CallSite {
                        path: "src/billing/retry.ts".into(),
                        start_line: 52,
                        end_line: 55,
                        excerpt: "await stripe.charges.create({ amount, source: customer.default_source });".into(),
                    }],
                    ai_verified: true,
                },
                issue_number: Some(419),
                issue_url: Some("https://github.com/acme/billing/issues/419".into()),
                triage: TriageStatus::Open,
            },
            AlertRecord {
                change: ApiChange {
                    id: "demo-stripe-issuing".into(),
                    api_id: "stripe".into(),
                    source_label: "OpenAPI".into(),
                    kind: ChangeKind::Breaking,
                    summary: "Parameter `spending_controls.interval` enum value `all_time` removed on `/v1/issuing/cards`".into(),
                    targets: vec!["/v1/issuing/cards".into()],
                    sunset_date: None,
                    evidence: Evidence::SpecDiff {
                        before: "enum includes all_time".into(),
                        after: "enum removed all_time".into(),
                    },
                    detection: Detection::Deterministic,
                    detected_at: now - 9600,
                },
                impact: ImpactReport {
                    verdict: ImpactVerdict::NotUsedHere,
                    explanation: "No calls to `/v1/issuing/cards` found in this repository.".into(),
                    call_sites: vec![],
                    ai_verified: true,
                },
                issue_number: None,
                issue_url: None,
                triage: TriageStatus::Open,
            },
        ];

        let pending_feeds = vec![PendingFeedEntry {
            api_id: "openai".into(),
            source_url: "https://platform.openai.com/docs/changelog/rss.xml".into(),
            entry: FeedEntry {
                id: "openai-2026-assistants".into(),
                title: "Assistants API v1 sunset schedule and Responses migration".into(),
                url: Some("https://platform.openai.com/docs/deprecations".into()),
                published: Some("2026-12-20".into()),
                body: "The Assistants v1 beta header will stop accepting requests on 2027-02-15. Migrate callers to the Responses API.".into(),
                content_hash: "demo-feed-hash-1".into(),
            },
            fetched_at: now - 1800,
        }];

        let org_blast_radius = vec![
            OrgRepoImpact {
                repo: "acme/billing".into(),
                api_id: "stripe".into(),
                verdict: ImpactVerdict::AffectsBreaking,
                call_sites: 2,
                issue_number: Some(418),
                issue_url: Some("https://github.com/acme/billing/issues/418".into()),
                is_current_repo: true,
            },
            OrgRepoImpact {
                repo: "acme/checkout-web".into(),
                api_id: "stripe".into(),
                verdict: ImpactVerdict::AffectsBreaking,
                call_sites: 1,
                issue_number: Some(92),
                issue_url: Some("https://github.com/acme/checkout-web/issues/92".into()),
                is_current_repo: false,
            },
            OrgRepoImpact {
                repo: "acme/marketing-site".into(),
                api_id: "stripe".into(),
                verdict: ImpactVerdict::NotUsedHere,
                call_sites: 0,
                issue_number: None,
                issue_url: None,
                is_current_repo: false,
            },
            OrgRepoImpact {
                repo: "acme/billing".into(),
                api_id: "openai".into(),
                verdict: ImpactVerdict::NeedsCheck,
                call_sites: 0,
                issue_number: None,
                issue_url: None,
                is_current_repo: true,
            },
        ];

        let local_registry = ApiRegistry {
            apis: vec![ApiEntry {
                id: partner.id.clone(),
                name: Some(partner.name.clone()),
                preset: None,
                pin: partner.pin.clone(),
                scope: partner.scope.clone(),
                notify: Some(partner.notify),
                auto_issue: Some(true),
                disabled: false,
                repos: vec![],
                sources: partner.sources.clone(),
                auth_env: partner.auth_env.clone(),
            }],
            ..Default::default()
        };

        Self {
            repo_slug: "acme/billing".into(),
            local_registry,
            has_local_file: true,
            org_registry: RegistryFile::Missing,
            repo_registry: RegistryFile::Missing,
            repo_manifest_sha: None,
            resolved: ResolvedRegistry {
                apis: vec![stripe, openai, partner],
                warnings: vec![],
                auto_issue: true,
                poll_interval_hours: slice_core::api_bot::DEFAULT_POLL_HOURS,
            },
            alerts,
            pending_feeds,
            held_drops: BTreeMap::new(),
            server_warnings: vec![],
            org_blast_radius,
            discovered: None,
            pending_share_pr: None,
            last_poll: Some(now - 900),
            busy: None,
            last_error: None,
            last_notice: None,
            store: None,
            persisted: PersistedState::default(),
            desktop_catchup_done: true,
            server_synced: true,
            manifest_rx: None,
            events: None,
        }
    }

    pub fn recompute_resolved(&mut self) {
        let local_file = if self.has_local_file && !self.local_registry.apis.is_empty() {
            RegistryFile::Loaded(self.local_registry.clone())
        } else {
            RegistryFile::Missing
        };
        let (effective_repo, origin, mark_local_ids) = match (&self.repo_registry, &local_file) {
            (RegistryFile::Loaded(r), RegistryFile::Loaded(l)) => {
                // Local apis.yml overrides/adds while pending share PR is open; keep untouched repo entries as
                // Origin::Repo so shared manifests never gain Local privileges.
                let mut merged = r.clone();
                let mut local_ids = HashSet::new();
                for entry in &l.apis {
                    local_ids.insert(entry.id.clone());
                    if let Some(pos) = merged.apis.iter().position(|a| a.id == entry.id) {
                        merged.apis[pos] = entry.clone();
                    } else {
                        merged.apis.push(entry.clone());
                    }
                }
                (RegistryFile::Loaded(merged), Origin::Repo, local_ids)
            }
            (RegistryFile::Loaded(_), _) => (self.repo_registry.clone(), Origin::Repo, HashSet::new()),
            (_, RegistryFile::Loaded(l)) => {
                let local_ids = l.apis.iter().map(|e| e.id.clone()).collect();
                (local_file, Origin::Local, local_ids)
            }
            (RegistryFile::Broken(e), _) => (RegistryFile::Broken(e.clone()), Origin::Repo, HashSet::new()),
            _ => (RegistryFile::Missing, Origin::Local, HashSet::new()),
        };
        self.resolved = resolve(&self.org_registry, &effective_repo, &self.repo_slug, origin);
        if !mark_local_ids.is_empty() {
            for api in &mut self.resolved.apis {
                if mark_local_ids.contains(&api.id) {
                    api.origin = Origin::Local;
                }
            }
        }
    }

    /// Merges server-exported alerts, pending feeds, held drops, warnings, and org blast radius into this repo's
    /// view without discarding local AI-verified call sites or local triage state.
    pub fn apply_server_export(&mut self, repo_slug: &str, exported: &ExportedState) {
        self.repo_slug = repo_slug.to_string();
        self.held_drops = exported.held_drops.clone();
        self.server_warnings = exported
            .warnings
            .iter()
            .filter(|w| w.repo == "*" || w.repo.eq_ignore_ascii_case(repo_slug))
            .cloned()
            .collect();
        self.last_poll = exported.last_poll.or(self.last_poll);

        if let Some((_, server_alerts)) = exported
            .alerts
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(repo_slug))
        {
            for sa in server_alerts {
                if let Some(existing) = self
                    .alerts
                    .iter_mut()
                    .find(|a| a.change.id == sa.change.id)
                {
                    // Keep local AI-verified impact & local dismissal; sync GitHub issue state.
                    if existing.issue_number.is_none() {
                        existing.issue_number = sa.issue_number;
                        existing.issue_url = sa.issue_url.clone();
                    }
                    if matches!(sa.triage, TriageStatus::Resolved { .. }) {
                        existing.triage = sa.triage.clone();
                    }
                } else {
                    self.alerts.push(sa.clone());
                }
            }
        }
        if let Some((_, feeds)) = exported
            .pending_feeds
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(repo_slug))
        {
            for pf in feeds {
                if !self.persisted.handled_feeds.contains(&pf.entry.content_hash)
                    && !self
                        .pending_feeds
                        .iter()
                        .any(|p| p.entry.content_hash == pf.entry.content_hash)
                {
                    self.pending_feeds.push(pf.clone());
                }
            }
        }
        self.org_blast_radius = gh::build_org_blast_radius(repo_slug, &self.alerts, Some(exported));
        self.save_persisted();
    }

    /// Updates `repo_slug` when the real GitHub `owner/name` becomes known and loads its manifests.
    pub fn sync_repo_slug(&mut self, slug: String) {
        if self.repo_slug.eq_ignore_ascii_case(&slug) {
            return;
        }
        self.repo_slug = slug;
        self.desktop_catchup_done = false;
        self.server_synced = false;
        self.recompute_resolved();
        self.load_github_manifests();
    }

    /// Returns the merged registry to write to `.github/slice-apis.yml` on "Share with repository", preserving all
    /// existing repository entries and updating/appending local entries.
    pub fn merged_share_registry(&self) -> ApiRegistry {
        let mut merged = match &self.repo_registry {
            RegistryFile::Loaded(existing) => existing.clone(),
            _ => ApiRegistry {
                version: self.local_registry.version,
                poll_interval_hours: self.local_registry.poll_interval_hours,
                auto_issue: self.local_registry.auto_issue,
                apis: Vec::new(),
            },
        };
        for entry in &self.local_registry.apis {
            if let Some(pos) = merged.apis.iter().position(|a| a.id == entry.id) {
                merged.apis[pos] = entry.clone();
            } else {
                merged.apis.push(entry.clone());
            }
        }
        merged
    }

    /// Ignores a pending prose RSS entry and persists the removal across restarts and future server exports.
    pub fn ignore_pending_feed(&mut self, content_hash: &str) {
        self.persisted.handled_feeds.insert(content_hash.to_string());
        self.pending_feeds
            .retain(|p| p.entry.content_hash != content_hash);
        self.save_persisted();
    }

    /// Adds or updates an API in the device-local registry (`apis.yml`).
    pub fn upsert_local_api(&mut self, entry: ApiEntry) {
        if let Some(pos) = self.local_registry.apis.iter().position(|a| a.id == entry.id) {
            self.local_registry.apis[pos] = entry;
        } else {
            self.local_registry.apis.push(entry);
        }
        self.has_local_file = true;
        if let Some(st) = &self.store
            && let Err(e) = st.save_local_registry(&self.local_registry)
        {
            self.last_error = Some(e);
        }
        self.recompute_resolved();
    }

    /// Removes an API from the device-local registry.
    pub fn remove_local_api(&mut self, api_id: &str) {
        self.local_registry.apis.retain(|a| a.id != api_id);
        if self.local_registry.apis.is_empty() {
            self.has_local_file = false;
            if let Some(st) = &self.store {
                let _ = st.remove_local_registry();
            }
        } else if let Some(st) = &self.store {
            let _ = st.save_local_registry(&self.local_registry);
        }
        self.recompute_resolved();
    }

    /// Fetches `<org>/.github` and `<repo>` `.github/slice-apis.yml` manifests and syncs closed `api-bot` issues
    /// on a dedicated worker thread so user actions never discard in-flight manifest loads.
    pub fn load_github_manifests(&mut self) {
        if cfg!(test)
            || self.manifest_rx.is_some()
            || slice_core::merge_app::RepoName::parse(&self.repo_slug).is_err()
        {
            return;
        }
        let repo = self.repo_slug.clone();
        let pending_pr = self.pending_share_pr.as_ref().map(|p| p.number);
        let org_repo = repo
            .split_once('/')
            .map(|(owner, _)| format!("{owner}/.github"));
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let org = match org_repo {
                Some(or) => gh::read_registry_from_github(&or).0,
                None => RegistryFile::Missing,
            };
            let (repo_reg, sha) = gh::read_registry_from_github(&repo);
            let closed_issues = gh::list_api_bot_issues(&repo)
                .unwrap_or_default()
                .into_iter()
                .filter(|i| i.state == "closed")
                .map(|i| i.number)
                .collect();
            let share_pr_state = pending_pr.and_then(|num| gh::pr_state(&repo, num));
            let _ = tx.send(Event::ManifestsLoaded {
                org,
                repo: repo_reg,
                sha,
                closed_issues,
                share_pr_state,
            });
        });
        self.manifest_rx = Some(rx);
    }

    fn spawn_job(&mut self, busy: Busy, work: impl FnOnce() -> Event + Send + 'static) {
        if self.busy.is_some() {
            return;
        }
        self.busy = Some(busy);
        self.last_error = None;
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(work());
        });
        self.events = Some(rx);
    }

    /// Scans `local_root` deterministically for external API SDKs, lockfiles, and `.env.example` hints.
    pub fn start_scan(&mut self, local_root: PathBuf) {
        self.spawn_job(Busy::Scanning, move || {
            Event::Scanned(discover_from_tree(&local_root))
        });
    }

    /// Runs a desktop fallback check across all resolved APIs (OpenAPI + RSS + Day-0 baseline).
    pub fn start_desktop_check(&mut self, local_root: Option<PathBuf>) {
        if self.busy.is_some() {
            return;
        }
        let apis = self.resolved.apis.clone();
        // Bind desktop env-var reads strictly to the exact source URLs authored alongside `auth_env` in the
        // user's local `apis.yml`, keeping shared org/repo URLs outside local secret approval.
        let mut local_auth_urls: HashMap<(String, String), HashSet<String>> = HashMap::new();
        if self.has_local_file {
            for entry in &self.local_registry.apis {
                if let Some(env) = &entry.auth_env {
                    let urls: HashSet<String> = entry
                        .sources
                        .iter()
                        .filter_map(|s| match s {
                            ApiSource::Openapi(u) | ApiSource::ChangelogRss(u) => Some(u.clone()),
                            _ => None,
                        })
                        .collect();
                    local_auth_urls.insert((entry.id.clone(), env.clone()), urls);
                }
            }
        }
        let mut persisted = self.persisted.clone();
        persisted.alerts = self.alerts.clone();
        persisted.pending_feeds = self.pending_feeds.clone();
        let repo_slug = self.repo_slug.clone();
        self.spawn_job(Busy::Checking, move || {
            Event::DesktopChecked(run_desktop_poll(
                &repo_slug,
                &apis,
                &local_auth_urls,
                local_root.as_deref(),
                persisted,
            ))
        });
    }

    /// Runs quote-verified read-only AI extraction on a pending prose RSS entry.
    pub fn start_prose_ai(&mut self, runner: AiRunner, feed_hash: String) {
        if self.busy.is_some() {
            return;
        }
        let Some(pf) = self
            .pending_feeds
            .iter()
            .find(|p| p.entry.content_hash == feed_hash)
            .cloned()
        else {
            return;
        };
        let api_id = pf.api_id.clone();
        self.spawn_job(Busy::ExtractingProse(api_id), move || {
            let cancel = Arc::new(AtomicBool::new(false));
            let result = ai_jobs::extract_prose_changes(
                &runner,
                &pf.api_id,
                "Changelog RSS",
                &pf.entry,
                unix_now(),
                &cancel,
            );
            Event::ProseExtracted { feed_hash, result }
        });
    }

    /// Runs hybrid deterministic + read-only AI impact mapping for one alert.
    pub fn start_impact_ai(
        &mut self,
        runner: AiRunner,
        local_root: Option<PathBuf>,
        change_id: String,
    ) {
        if self.busy.is_some() {
            return;
        }
        let Some(alert) = self.alerts.iter().find(|a| a.change.id == change_id).cloned() else {
            return;
        };
        let Some(api) = self
            .resolved
            .apis
            .iter()
            .find(|a| a.id == alert.change.api_id)
            .cloned()
        else {
            return;
        };
        let busy = Busy::MappingImpact(change_id.clone());
        self.spawn_job(busy, move || {
            let cancel = Arc::new(AtomicBool::new(false));
            let result = ai_jobs::map_impact(
                &runner,
                local_root.as_deref(),
                &api,
                &alert.change,
                &cancel,
            );
            Event::ImpactMapped { change_id, result }
        });
    }

    /// Drops a manual snapshot (OpenAPI YAML/JSON or plain/Markdown partner release notes) for `api_id`.
    pub fn drop_manual_snapshot(
        &mut self,
        api_id: String,
        title: String,
        content: String,
        local_root: Option<PathBuf>,
    ) {
        if self.busy.is_some() {
            return;
        }
        let Some(api) = self.resolved.apis.iter().find(|a| a.id == api_id).cloned() else {
            return;
        };
        let mut persisted = self.persisted.clone();
        persisted.alerts = self.alerts.clone();
        self.spawn_job(Busy::Checking, move || {
            let now = unix_now();
            let res = match parse_openapi(&content) {
                Ok(new_spec) => {
                    let key = format!("manual:{api_id}");
                    if let Some(old) = persisted.openapi_snapshots.get(&key).cloned() {
                        match diff_openapi(&api_id, "Manual snapshot", &old, &new_spec, now, false)
                        {
                            DiffOutcome::SuspiciousDrop(drop) => Ok(
                                ManualOutcome::SuspiciousDrop(key, drop, Box::new(new_spec)),
                            ),
                            DiffOutcome::Changes(changes) => {
                                let snapshot = match local_root.as_deref() {
                                    Some(root) => match DefaultBranchSnapshot::open(root) {
                                        Some(s) => Some(s),
                                        None => {
                                            return Event::ManualSnapshot(Err(
                                                "Couldn't snapshot this repository's default branch for API search.".into(),
                                            ));
                                        }
                                    },
                                    None => None,
                                };
                                let snap_root = snapshot.as_ref().map(DefaultBranchSnapshot::path);
                                persisted.openapi_snapshots.insert(key, new_spec);
                                let mut added = 0;
                                for c in changes {
                                    if !matches_notify(api.notify, c.kind) {
                                        continue;
                                    }
                                    let hits = snap_root
                                        .map(|r| search_tree(r, &c.targets, &api.scope))
                                        .unwrap_or_default();
                                    let verdict = if hits.is_empty() && snap_root.is_some() {
                                        ImpactVerdict::NotUsedHere
                                    } else {
                                        verdict_for_kind(c.kind)
                                    };
                                    let call_sites = hits
                                        .into_iter()
                                        .take(10)
                                        .map(|h| CallSite {
                                            path: h.path,
                                            start_line: h.line,
                                            end_line: h.line,
                                            excerpt: h.text,
                                        })
                                        .collect();
                                    if !persisted.alerts.iter().any(|a| a.change.id == c.id) {
                                        persisted.alerts.push(AlertRecord {
                                            change: c,
                                            impact: ImpactReport {
                                                verdict,
                                                explanation: "Detected from manual OpenAPI snapshot.".into(),
                                                call_sites,
                                                ai_verified: false,
                                            },
                                            issue_number: None,
                                            issue_url: None,
                                            triage: TriageStatus::Open,
                                        });
                                        added += 1;
                                    }
                                }
                                Ok(ManualOutcome::OpenapiChanges { persisted, added })
                            }
                        }
                    } else {
                        persisted.openapi_snapshots.insert(key, new_spec);
                        Ok(ManualOutcome::OpenapiBaseline { api_id, persisted })
                    }
                }
                Err(_) => {
                    let hash = blake3::hash(content.as_bytes()).to_hex()[..16].to_string();
                    Ok(ManualOutcome::ProseQueued(PendingFeedEntry {
                        api_id,
                        source_url: "manual-drop".into(),
                        entry: FeedEntry {
                            id: hash.clone(),
                            title: if title.trim().is_empty() {
                                "Manual release notes".into()
                            } else {
                                title
                            },
                            url: None,
                            published: None,
                            body: content,
                            content_hash: hash,
                        },
                        fetched_at: now,
                    }))
                }
            };
            Event::ManualSnapshot(res)
        });
    }

    fn api_display_name(&self, api_id: &str) -> String {
        self.resolved
            .apis
            .iter()
            .find(|a| a.id == api_id)
            .map(|a| a.name.clone())
            .unwrap_or_else(|| api_id.to_string())
    }

    /// Files a GitHub Issue on `self.repo_slug` for `change_id`.
    pub fn start_create_issue(&mut self, change_id: String) {
        if self.busy.is_some() {
            return;
        }
        let Some(alert) = self.alerts.iter().find(|a| a.change.id == change_id).cloned() else {
            return;
        };
        let api_name = self.api_display_name(&alert.change.api_id);
        let repo = self.repo_slug.clone();
        self.spawn_job(Busy::IssueAction, move || Event::IssueCreated {
            change_id,
            result: gh::create_issue(&repo, &api_name, &alert.change, &alert.impact),
        });
    }

    /// Posts verified `file:line` call sites onto existing GitHub Issue `#N`.
    pub fn start_post_call_sites(&mut self, change_id: String) {
        if self.busy.is_some() {
            return;
        }
        let Some(alert) = self.alerts.iter().find(|a| a.change.id == change_id).cloned() else {
            return;
        };
        let Some(num) = alert.issue_number else {
            return;
        };
        let api_name = self.api_display_name(&alert.change.api_id);
        let repo = self.repo_slug.clone();
        self.spawn_job(Busy::IssueAction, move || {
            Event::IssueCommented(
                gh::post_call_sites_comment(&repo, num, &api_name, &alert.impact).map(|()| num),
            )
        });
    }

    /// Dismisses an alert locally, optionally also closing its GitHub Issue `#N`.
    pub fn dismiss_alert(&mut self, change_id: &str, also_close_issue: bool) {
        let mut issue_to_close = None;
        if let Some(a) = self.alerts.iter_mut().find(|a| a.change.id == change_id) {
            a.triage = TriageStatus::Dismissed {
                note: None,
                at: unix_now(),
            };
            if also_close_issue {
                issue_to_close = a.issue_number;
            }
        }
        self.save_persisted();
        if let Some(num) = issue_to_close {
            let repo = self.repo_slug.clone();
            let cid = change_id.to_string();
            self.spawn_job(Busy::IssueAction, move || Event::IssueClosed {
                change_id: cid,
                issue_number: num,
                result: gh::close_issue(&repo, num),
            });
        }
    }

    /// Shares local `apis.yml` merged with any existing `.github/slice-apis.yml` via direct commit or pull request.
    pub fn start_share(&mut self, as_pr: bool) {
        if self.busy.is_some() {
            return;
        }
        let shared_entries = self.local_registry.apis.clone();
        let yaml = to_yaml(&self.merged_share_registry());
        let repo = self.repo_slug.clone();
        let sha = self.repo_manifest_sha.clone();
        self.spawn_job(Busy::Sharing, move || Event::Shared {
            as_pr,
            shared_entries,
            result: gh::share_manifest(&repo, &yaml, sha.as_deref(), as_pr),
        });
    }

    /// Retires only the local entries that were unchanged since they were shared, preserving any edits or newly
    /// added local APIs made while a share PR or commit was in flight.
    fn retire_shared_local_entries(&mut self, shared: &[ApiEntry]) {
        if !shared.is_empty() {
            self.local_registry
                .apis
                .retain(|entry| !shared.contains(entry));
        } else if let RegistryFile::Loaded(repo_reg) = &self.repo_registry {
            self.local_registry
                .apis
                .retain(|entry| !repo_reg.apis.iter().any(|r| r.id == entry.id));
        } else {
            self.local_registry.apis.clear();
        }
        if self.local_registry.apis.is_empty() {
            self.has_local_file = false;
            if let Some(st) = &self.store {
                let _ = st.remove_local_registry();
            }
        } else {
            self.has_local_file = true;
            if let Some(st) = &self.store {
                let _ = st.save_local_registry(&self.local_registry);
            }
        }
    }

    /// Builds a Markdown migration brief for `change_id`.
    pub fn migration_brief(&self, change_id: &str) -> Option<String> {
        let alert = self.alerts.iter().find(|a| a.change.id == change_id)?;
        let api = self
            .resolved
            .apis
            .iter()
            .find(|a| a.id == alert.change.api_id);
        let name = api.map(|a| a.name.as_str()).unwrap_or(&alert.change.api_id);
        let pin = api.and_then(|a| a.pin.as_deref());
        Some(gh::format_migration_brief(
            name,
            pin,
            &alert.change,
            &alert.impact,
        ))
    }

    fn save_persisted(&mut self) {
        self.persisted.alerts = self.alerts.clone();
        self.persisted.pending_feeds = self.pending_feeds.clone();
        self.persisted.held_drops = self.held_drops.clone();
        self.persisted.pending_share_pr = self.pending_share_pr.clone();
        self.persisted.last_desktop_poll = self.last_poll;
        if let Some(st) = &self.store {
            let _ = st.save_state(&self.persisted);
        }
    }

    /// Confirms a held >50% OpenAPI drop in desktop-only mode on a background worker thread so snapshotting
    /// and diffing a large repository never freezes the UI window. The held drop and candidate spec stay
    /// persisted until the background job lands so switching repositories or closing Slice never loses them.
    pub fn confirm_desktop_drop(&mut self, drop_key: &str, local_root: Option<PathBuf>) {
        if self.busy.is_some() {
            return;
        }
        let Some(drop) = self.held_drops.get(drop_key).cloned() else {
            return;
        };
        if let (Some(new_spec), Some(old_spec)) = (
            self.persisted.held_drop_specs.get(drop_key).cloned(),
            self.persisted.openapi_snapshots.get(drop_key).cloned(),
        ) {
            let api = self
                .resolved
                .apis
                .iter()
                .find(|a| a.id == drop.api_id)
                .cloned();
            let notify = api
                .as_ref()
                .map(|a| a.notify)
                .unwrap_or(NotifyLevel::BreakingAndDeprecations);
            let scope = api.map(|a| a.scope).unwrap_or_default();
            let key = drop_key.to_string();
            let api_id = drop.api_id;
            self.spawn_job(Busy::Checking, move || {
                let snapshot = match local_root.as_deref() {
                    Some(root) => match DefaultBranchSnapshot::open(root) {
                        Some(s) => Some(s),
                        None => {
                            return Event::DesktopDropConfirmed {
                                drop_key: key,
                                api_id,
                                result: Err(
                                    "Couldn't snapshot this repository's default branch for drop confirmation.".into(),
                                ),
                            };
                        }
                    },
                    None => None,
                };
                let snap_root = snapshot.as_ref().map(DefaultBranchSnapshot::path);
                let mut alerts = Vec::new();
                if let DiffOutcome::Changes(changes) =
                    diff_openapi(&api_id, "OpenAPI", &old_spec, &new_spec, unix_now(), true)
                {
                    for c in changes {
                        if !matches_notify(notify, c.kind) {
                            continue;
                        }
                        let hits = snap_root
                            .map(|r| search_tree(r, &c.targets, &scope))
                            .unwrap_or_default();
                        let verdict = if snap_root.is_some() && hits.is_empty() {
                            ImpactVerdict::NotUsedHere
                        } else {
                            verdict_for_kind(c.kind)
                        };
                        let sites = hits
                            .into_iter()
                            .take(10)
                            .map(|h| CallSite {
                                path: h.path,
                                start_line: h.line,
                                end_line: h.line,
                                excerpt: h.text,
                            })
                            .collect();
                        alerts.push(AlertRecord {
                            change: c,
                            impact: ImpactReport {
                                verdict,
                                explanation: "Accepted confirmed >50% OpenAPI drop.".into(),
                                call_sites: sites,
                                ai_verified: false,
                            },
                            issue_number: None,
                            issue_url: None,
                            triage: TriageStatus::Open,
                        });
                    }
                }
                Event::DesktopDropConfirmed {
                    drop_key: key,
                    api_id,
                    result: Ok((new_spec, alerts)),
                }
            });
        } else {
            self.held_drops.remove(drop_key);
            self.persisted.held_drops.remove(drop_key);
            self.persisted.http_cache.remove(drop_key);
            self.persisted.allow_drop_once.insert(drop_key.to_string());
            self.last_notice = Some(format!(
                "Confirmed spec drop for {}; next check will accept it.",
                drop.api_id
            ));
            self.save_persisted();
        }
    }

    pub fn land(&mut self) -> bool {
        let mut changed = false;
        if let Some(rx) = &self.manifest_rx {
            match rx.try_recv() {
                Ok(ev) => {
                    self.manifest_rx = None;
                    self.apply_event(ev);
                    changed = true;
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => {
                    self.manifest_rx = None;
                    changed = true;
                }
            }
        }
        if let Some(rx) = &self.events {
            match rx.try_recv() {
                Ok(ev) => {
                    self.events = None;
                    self.busy = None;
                    self.apply_event(ev);
                    changed = true;
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => {
                    self.events = None;
                    self.busy = None;
                    changed = true;
                }
            }
        }
        changed
    }

    fn apply_event(&mut self, event: Event) {
        match event {
            Event::ManifestsLoaded {
                org,
                repo,
                sha,
                closed_issues,
                share_pr_state,
            } => {
                self.org_registry = org;
                self.repo_registry = repo;
                self.repo_manifest_sha = sha;
                // Only retire unchanged local entries once the share PR actually merged (preserving any later
                // local edits or additions made while the PR was open).
                match share_pr_state.as_deref() {
                    Some("MERGED") => {
                        let shared = self
                            .pending_share_pr
                            .take()
                            .map(|p| p.shared_entries)
                            .unwrap_or_default();
                        self.retire_shared_local_entries(&shared);
                    }
                    Some("CLOSED") => {
                        self.pending_share_pr = None;
                    }
                    _ => {}
                }
                for alert in &mut self.alerts {
                    if let Some(num) = alert.issue_number
                        && closed_issues.contains(&num)
                    {
                        alert.triage = TriageStatus::Resolved { issue: num };
                    }
                }
                self.recompute_resolved();
                self.save_persisted();
            }
            Event::Scanned(found) => {
                self.discovered = Some(found);
            }
            Event::DesktopChecked(Ok(out)) => {
                // Merge fresh check results without clobbering concurrent local Dismiss / Ignore / AI updates.
                self.persisted.openapi_snapshots = out.persisted.openapi_snapshots;
                self.persisted.seen_feeds = out.persisted.seen_feeds;
                self.persisted.http_cache = out.persisted.http_cache;
                self.persisted.held_drops = out.persisted.held_drops.clone();
                self.persisted.held_drop_specs = out.persisted.held_drop_specs;
                self.persisted.allow_drop_once = out.persisted.allow_drop_once;
                self.persisted.last_desktop_poll = out.persisted.last_desktop_poll;
                self.persisted
                    .handled_feeds
                    .extend(out.persisted.handled_feeds);
                for alert in out.persisted.alerts {
                    if !self.alerts.iter().any(|a| a.change.id == alert.change.id) {
                        self.alerts.push(alert);
                    }
                }
                for pf in out.persisted.pending_feeds {
                    if !self.persisted.handled_feeds.contains(&pf.entry.content_hash)
                        && !self
                            .pending_feeds
                            .iter()
                            .any(|p| p.entry.content_hash == pf.entry.content_hash)
                    {
                        self.pending_feeds.push(pf);
                    }
                }
                self.held_drops = out.persisted.held_drops;
                self.last_poll = self.persisted.last_desktop_poll;
                self.server_warnings = out.warnings;
                self.last_notice = Some(format!(
                    "Checked APIs: {} new alert(s), {} prose update(s) queued.",
                    out.new_alerts, out.new_feeds
                ));
                self.save_persisted();
            }
            Event::DesktopChecked(Err(e)) => self.last_error = Some(e),
            Event::ProseExtracted { feed_hash, result } => match result {
                Ok((changes, dropped)) => {
                    self.persisted.handled_feeds.insert(feed_hash.clone());
                    self.pending_feeds
                        .retain(|p| p.entry.content_hash != feed_hash);
                    let added = changes.len();
                    for c in changes {
                        if !self.alerts.iter().any(|a| a.change.id == c.id) {
                            let verdict = match c.kind {
                                ChangeKind::Breaking => ImpactVerdict::AffectsBreaking,
                                ChangeKind::Deprecation => ImpactVerdict::AffectsDeprecation,
                                _ => ImpactVerdict::NeedsCheck,
                            };
                            self.alerts.push(AlertRecord {
                                change: c,
                                impact: ImpactReport {
                                    verdict,
                                    explanation: "Extracted with verified verbatim quote. Run impact check to map exact call sites.".into(),
                                    call_sites: vec![],
                                    // Keep ai_verified = false until code-usage impact check runs!
                                    ai_verified: false,
                                },
                                issue_number: None,
                                issue_url: None,
                                triage: TriageStatus::Open,
                            });
                        }
                    }
                    self.last_notice = Some(format!(
                        "AI review extracted {added} verified change(s) ({dropped} unverified dropped)."
                    ));
                    self.save_persisted();
                }
                Err(e) => self.last_error = Some(e),
            },
            Event::ImpactMapped { change_id, result } => match result {
                Ok(report) => {
                    if let Some(a) = self.alerts.iter_mut().find(|a| a.change.id == change_id) {
                        a.impact = report;
                    }
                    self.save_persisted();
                }
                Err(e) => self.last_error = Some(e),
            },
            Event::IssueCreated { change_id, result } => match result {
                Ok((num, url)) => {
                    if let Some(a) = self.alerts.iter_mut().find(|a| a.change.id == change_id) {
                        a.issue_number = Some(num);
                        a.issue_url = Some(url);
                    }
                    self.last_notice = Some(format!("Created GitHub Issue #{num}."));
                    self.save_persisted();
                }
                Err(e) => self.last_error = Some(e),
            },
            Event::IssueCommented(Ok(num)) => {
                self.last_notice = Some(format!("Posted verified call sites to #{num}."));
            }
            Event::IssueCommented(Err(e)) => self.last_error = Some(e),
            Event::IssueClosed {
                change_id,
                issue_number,
                result,
            } => match result {
                Ok(()) => {
                    if let Some(a) = self.alerts.iter_mut().find(|a| a.change.id == change_id) {
                        a.triage = TriageStatus::Resolved {
                            issue: issue_number,
                        };
                    }
                    self.last_notice = Some(format!("Closed GitHub Issue #{issue_number}."));
                    self.save_persisted();
                }
                Err(e) => self.last_error = Some(e),
            },
            Event::Shared {
                as_pr,
                shared_entries,
                result,
            } => match result {
                Ok(Some(mut pr)) => {
                    pr.shared_entries = shared_entries;
                    self.last_notice = Some(format!("Opened pull request #{}.", pr.number));
                    self.pending_share_pr = Some(pr);
                    self.save_persisted();
                }
                Ok(None) => {
                    if !as_pr {
                        self.repo_registry = RegistryFile::Loaded(self.merged_share_registry());
                        self.retire_shared_local_entries(&shared_entries);
                        self.recompute_resolved();
                        self.last_notice = Some("Committed .github/slice-apis.yml.".into());
                        self.save_persisted();
                    }
                }
                Err(e) => self.last_error = Some(e),
            },
            Event::DesktopDropConfirmed {
                drop_key,
                api_id,
                result,
            } => match result {
                Ok((new_spec, alerts)) => {
                    self.held_drops.remove(&drop_key);
                    self.persisted.held_drops.remove(&drop_key);
                    self.persisted.held_drop_specs.remove(&drop_key);
                    self.persisted.http_cache.remove(&drop_key);
                    self.persisted.openapi_snapshots.insert(drop_key, new_spec);
                    let mut added = 0;
                    for alert in alerts {
                        if !self.alerts.iter().any(|a| a.change.id == alert.change.id) {
                            self.alerts.push(alert);
                            added += 1;
                        }
                    }
                    self.last_notice = Some(format!(
                        "Confirmed spec drop for {api_id}; recorded {added} change(s)."
                    ));
                    self.save_persisted();
                }
                Err(e) => self.last_error = Some(e),
            },
            Event::ManualSnapshot(Ok(outcome)) => match outcome {
                ManualOutcome::OpenapiBaseline { api_id, persisted } => {
                    self.persisted.openapi_snapshots = persisted.openapi_snapshots;
                    self.last_notice = Some(format!(
                        "Saved baseline OpenAPI snapshot for {api_id}. Drop a newer spec later to diff."
                    ));
                    self.save_persisted();
                }
                ManualOutcome::OpenapiChanges { persisted, added } => {
                    self.persisted.openapi_snapshots = persisted.openapi_snapshots;
                    for alert in persisted.alerts {
                        if !self.alerts.iter().any(|a| a.change.id == alert.change.id) {
                            self.alerts.push(alert);
                        }
                    }
                    self.last_notice = Some(format!("Manual OpenAPI diff found {added} change(s)."));
                    self.save_persisted();
                }
                ManualOutcome::SuspiciousDrop(drop_key, drop, held_spec) => {
                    self.held_drops.insert(drop_key.clone(), drop);
                    self.persisted.held_drop_specs.insert(drop_key, *held_spec);
                    self.save_persisted();
                }
                ManualOutcome::ProseQueued(pf) => {
                    self.pending_feeds.push(pf);
                    self.last_notice = Some("Queued manual release notes for quote-verified AI review.".into());
                    self.save_persisted();
                }
            },
            Event::ManualSnapshot(Err(e)) => self.last_error = Some(e),
        }
    }
}

pub fn poll(s: &mut State, now: f64, tx: &mut rune::Tx) -> bool {
    const SERVER_REFRESH_SECS: u64 = 60;
    let mut changed = s.api_bot.land();

    if let Some(slug) = github_repo(s) {
        s.api_bot.sync_repo_slug(slug.clone());
        let server_app = slug
            .split_once('/')
            .and_then(|(owner, _)| s.api_apps.for_owner(owner).map(|a| a.app.clone()));

        if let Some(app) = server_app {
            let needs_initial =
                !s.api_apps.exports.contains_key(&app) || !s.api_apps.status.contains_key(&app);
            if needs_initial {
                s.api_apps.refresh(&app);
            } else if let Some(Reading::Read { value, at, again }) = s.api_apps.exports.get(&app) {
                if !s.api_bot.server_synced {
                    let exported = value.clone();
                    s.api_bot.apply_server_export(&slug, &exported);
                    s.api_bot.server_synced = true;
                    changed = true;
                }
                if s.route == Route::ApiBot
                    && !*again
                    && at.elapsed() >= Duration::from_secs(SERVER_REFRESH_SECS)
                {
                    s.api_apps.refresh(&app);
                }
            }
            if !cfg!(test) && s.route == Route::ApiBot {
                tx.wake_at(now + SERVER_REFRESH_SECS as f64);
            }
        } else if !cfg!(test)
            && s.is_local()
            && s.api_bot.manifest_rx.is_none()
            && s.api_bot.busy.is_none()
            && !s.api_bot.resolved.apis.is_empty()
            && !s.api_bot.desktop_catchup_done
        {
            s.api_bot.desktop_catchup_done = true;
            let interval_secs = i64::from(s.api_bot.resolved.poll_interval_hours) * 3600;
            let due = s
                .api_bot
                .last_poll
                .is_none_or(|last| unix_now().saturating_sub(last) >= interval_secs);
            if due {
                let root = match s.local.location() {
                    Some(Location::Local(p)) => Some(p.clone()),
                    _ => None,
                };
                s.api_bot.start_desktop_check(root);
                changed = true;
            }
        }
    }

    if s.api_bot.events.is_some() || s.api_bot.manifest_rx.is_some() {
        tx.wake_at(now + 0.15);
    }
    changed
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

fn verdict_for_kind(kind: ChangeKind) -> ImpactVerdict {
    match kind {
        ChangeKind::Breaking => ImpactVerdict::AffectsBreaking,
        ChangeKind::Deprecation => ImpactVerdict::AffectsDeprecation,
        ChangeKind::Behavior | ChangeKind::Additive => ImpactVerdict::Relevant,
    }
}

fn authorize_desktop_token(
    repo_slug: &str,
    api: &ResolvedApi,
    url: &str,
    local_auth_urls: &HashMap<(String, String), HashSet<String>>,
    warnings: &mut Vec<ServerWarning>,
) -> Result<Option<String>, ()> {
    let Some(name) = api.auth_env.as_deref() else {
        return Ok(None);
    };
    let approved_url = local_auth_urls
        .get(&(api.id.clone(), name.to_string()))
        .is_some_and(|urls| urls.contains(url));
    if !approved_url {
        warnings.push(ServerWarning {
            repo: repo_slug.to_string(),
            api_id: Some(api.id.clone()),
            message: format!(
                "Desktop polling does not read env var `{name}` for shared or inherited URL `{url}` on `{}`; configure a host-scoped secret on your Slice API Bot server.",
                api.id
            ),
        });
        return Err(());
    }
    match std::env::var(name) {
        Ok(val) if !val.is_empty() => Ok(Some(val)),
        _ => {
            warnings.push(ServerWarning {
                repo: repo_slug.to_string(),
                api_id: Some(api.id.clone()),
                message: format!(
                    "Missing local env var `{name}` for `{}`; skipping authenticated source.",
                    api.id
                ),
            });
            Err(())
        }
    }
}

fn run_desktop_poll(
    repo_slug: &str,
    apis: &[ResolvedApi],
    local_auth_urls: &HashMap<(String, String), HashSet<String>>,
    local_root: Option<&std::path::Path>,
    mut persisted: PersistedState,
) -> Result<DesktopPollOut, String> {
    let now = unix_now();
    let mut new_alerts = 0usize;
    let mut new_feeds = 0usize;
    let mut warnings = Vec::new();
    let snapshot = match local_root {
        Some(root) => Some(DefaultBranchSnapshot::open(root).ok_or_else(|| {
            "Couldn't snapshot this repository's default branch for API checks; watermarks were left unchanged so the next check will retry.".to_string()
        })?),
        None => None,
    };
    let snap_root = snapshot.as_ref().map(DefaultBranchSnapshot::path);

    for api in apis {
        for source in &api.sources {
            match source {
                ApiSource::Openapi(url) => {
                    let Ok(token) =
                        authorize_desktop_token(repo_slug, api, url, local_auth_urls, &mut warnings)
                    else {
                        continue;
                    };
                    let key = format!("openapi:{}:{url}", api.id);
                    let cached = persisted.http_cache.get(&key).cloned();
                    match fetch::fetch_url(url, cached.as_ref(), token.as_deref()) {
                        Ok(fetch::FetchResult::NotModified) => {}
                        Ok(fetch::FetchResult::Fresh { body, cache }) => {
                            persisted.http_cache.insert(key.clone(), cache);
                            match parse_openapi(&body) {
                                Ok(new_spec) => {
                                    if let Some(old) = persisted.openapi_snapshots.get(&key).cloned()
                                    {
                                        let allow_drop = persisted.allow_drop_once.remove(&key);
                                        match diff_openapi(
                                            &api.id,
                                            &format!("OpenAPI ({url})"),
                                            &old,
                                            &new_spec,
                                            now,
                                            allow_drop,
                                        ) {
                                            DiffOutcome::SuspiciousDrop(drop) => {
                                                persisted.http_cache.remove(&key);
                                                persisted.held_drops.insert(key.clone(), drop);
                                                persisted.held_drop_specs.insert(key, new_spec);
                                            }
                                            DiffOutcome::Changes(changes) => {
                                                persisted.held_drops.remove(&key);
                                                persisted.held_drop_specs.remove(&key);
                                                persisted.openapi_snapshots.insert(key, new_spec);
                                                for c in changes {
                                                    if !matches_notify(api.notify, c.kind) {
                                                        continue;
                                                    }
                                                    let hits = snap_root
                                                        .map(|r| search_tree(r, &c.targets, &api.scope))
                                                        .unwrap_or_default();
                                                    let verdict = if snap_root.is_some()
                                                        && hits.is_empty()
                                                    {
                                                        ImpactVerdict::NotUsedHere
                                                    } else {
                                                        verdict_for_kind(c.kind)
                                                    };
                                                    let sites = hits
                                                        .into_iter()
                                                        .take(10)
                                                        .map(|h| CallSite {
                                                            path: h.path,
                                                            start_line: h.line,
                                                            end_line: h.line,
                                                            excerpt: h.text,
                                                        })
                                                        .collect();
                                                    if !persisted
                                                        .alerts
                                                        .iter()
                                                        .any(|a| a.change.id == c.id)
                                                    {
                                                        persisted.alerts.push(AlertRecord {
                                                            change: c,
                                                            impact: ImpactReport {
                                                                verdict,
                                                                explanation: "Detected by desktop OpenAPI diff.".into(),
                                                                call_sites: sites,
                                                                ai_verified: false,
                                                            },
                                                            issue_number: None,
                                                            issue_url: None,
                                                            triage: TriageStatus::Open,
                                                        });
                                                        new_alerts += 1;
                                                    }
                                                }
                                            }
                                        }
                                    } else {
                                        // Day-0 baseline
                                        persisted.openapi_snapshots.insert(key, new_spec);
                                    }
                                }
                                Err(e) => warnings.push(ServerWarning {
                                    repo: repo_slug.to_string(),
                                    api_id: Some(api.id.clone()),
                                    message: e,
                                }),
                            }
                        }
                        Err(e) => warnings.push(ServerWarning {
                            repo: repo_slug.to_string(),
                            api_id: Some(api.id.clone()),
                            message: e,
                        }),
                    }
                }
                ApiSource::ChangelogRss(url) => {
                    let Ok(token) =
                        authorize_desktop_token(repo_slug, api, url, local_auth_urls, &mut warnings)
                    else {
                        continue;
                    };
                    let key = format!("rss:{}:{url}", api.id);
                    let cached = persisted.http_cache.get(&key).cloned();
                    match fetch::fetch_url(url, cached.as_ref(), token.as_deref()) {
                        Ok(fetch::FetchResult::NotModified) => {}
                        Ok(fetch::FetchResult::Fresh { body, cache }) => {
                            persisted.http_cache.insert(key.clone(), cache);
                            if let Ok(entries) = parse_rss_or_atom(&body) {
                                if let Some(seen) = persisted.seen_feeds.get_mut(&key) {
                                    let fresh = dedupe_entries(seen, entries);
                                    for e in fresh {
                                        seen.insert(e.content_hash.clone());
                                        persisted.pending_feeds.push(PendingFeedEntry {
                                            api_id: api.id.clone(),
                                            source_url: url.clone(),
                                            entry: e,
                                            fetched_at: now,
                                        });
                                        new_feeds += 1;
                                    }
                                } else {
                                    let baseline: HashSet<String> =
                                        entries.into_iter().map(|e| e.content_hash).collect();
                                    persisted.seen_feeds.insert(key, baseline);
                                }
                            }
                        }
                        Err(e) => warnings.push(ServerWarning {
                            repo: repo_slug.to_string(),
                            api_id: Some(api.id.clone()),
                            message: e,
                        }),
                    }
                }
                ApiSource::GitSpec(gs) => {
                    let target_repo = gs.repo.as_deref().unwrap_or(repo_slug);
                    let key = format!(
                        "git_spec:{}:{target_repo}:{}:{}",
                        api.id,
                        gs.path,
                        gs.git_ref.as_deref().unwrap_or("")
                    );
                    match gh::read_file_from_github(target_repo, &gs.path, gs.git_ref.as_deref()) {
                        Ok(Some(body)) => match parse_openapi(&body) {
                            Ok(new_spec) => {
                                if let Some(old) = persisted.openapi_snapshots.get(&key).cloned() {
                                    let allow_drop = persisted.allow_drop_once.remove(&key);
                                    match diff_openapi(
                                        &api.id,
                                        &format!("git_spec ({target_repo}:{})", gs.path),
                                        &old,
                                        &new_spec,
                                        now,
                                        allow_drop,
                                    ) {
                                        DiffOutcome::SuspiciousDrop(drop) => {
                                            persisted.held_drops.insert(key.clone(), drop);
                                            persisted.held_drop_specs.insert(key, new_spec);
                                        }
                                        DiffOutcome::Changes(changes) => {
                                            persisted.held_drops.remove(&key);
                                            persisted.held_drop_specs.remove(&key);
                                            persisted.openapi_snapshots.insert(key, new_spec);
                                            for c in changes {
                                                if !matches_notify(api.notify, c.kind) {
                                                    continue;
                                                }
                                                let hits = snap_root
                                                    .map(|r| search_tree(r, &c.targets, &api.scope))
                                                    .unwrap_or_default();
                                                let verdict = if snap_root.is_some()
                                                    && hits.is_empty()
                                                {
                                                    ImpactVerdict::NotUsedHere
                                                } else {
                                                    verdict_for_kind(c.kind)
                                                };
                                                let sites = hits
                                                    .into_iter()
                                                    .take(10)
                                                    .map(|h| CallSite {
                                                        path: h.path,
                                                        start_line: h.line,
                                                        end_line: h.line,
                                                        excerpt: h.text,
                                                    })
                                                    .collect();
                                                if !persisted
                                                    .alerts
                                                    .iter()
                                                    .any(|a| a.change.id == c.id)
                                                {
                                                    persisted.alerts.push(AlertRecord {
                                                        change: c,
                                                        impact: ImpactReport {
                                                            verdict,
                                                            explanation: "Detected by desktop git_spec diff.".into(),
                                                            call_sites: sites,
                                                            ai_verified: false,
                                                        },
                                                        issue_number: None,
                                                        issue_url: None,
                                                        triage: TriageStatus::Open,
                                                    });
                                                    new_alerts += 1;
                                                }
                                            }
                                        }
                                    }
                                } else {
                                    persisted.openapi_snapshots.insert(key, new_spec);
                                }
                            }
                            Err(e) => warnings.push(ServerWarning {
                                repo: repo_slug.to_string(),
                                api_id: Some(api.id.clone()),
                                message: e,
                            }),
                        },
                        Ok(None) => warnings.push(ServerWarning {
                            repo: repo_slug.to_string(),
                            api_id: Some(api.id.clone()),
                            message: format!("git_spec `{target_repo}:{}` not found.", gs.path),
                        }),
                        Err(e) => warnings.push(ServerWarning {
                            repo: repo_slug.to_string(),
                            api_id: Some(api.id.clone()),
                            message: e,
                        }),
                    }
                }
                ApiSource::SdkReleases(sdk_repo) => {
                    let key = format!("sdk:{}:{sdk_repo}", api.id);
                    match gh::list_github_releases(sdk_repo)
                        .and_then(|v| parse_github_releases(&v))
                    {
                        Ok(releases) => {
                            let new_releases: Vec<_> = if let Some(seen) =
                                persisted.seen_feeds.get_mut(&key)
                            {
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
                                persisted.seen_feeds.insert(key, baseline);
                                Vec::new()
                            };
                            if !new_releases.is_empty() {
                                if let Some(root) = snap_root {
                                    let installed = installed_sdk_versions_by_ecosystem(root);
                                    let bindings = sdk_packages_for_repo(sdk_repo);
                                    if !bindings.is_empty() {
                                        for &(eco, pkg) in bindings {
                                            if let Some(ver) =
                                                installed.get(&(eco, pkg.to_string()))
                                            {
                                                for change in check_sdk_major_bumps(
                                                    &api.id,
                                                    sdk_repo,
                                                    pkg,
                                                    ver,
                                                    &new_releases,
                                                    now,
                                                ) {
                                                    if !persisted
                                                        .alerts
                                                        .iter()
                                                        .any(|a| a.change.id == change.id)
                                                    {
                                                        persisted.alerts.push(AlertRecord {
                                                            change,
                                                            impact: ImpactReport {
                                                                verdict: ImpactVerdict::AffectsBreaking,
                                                                explanation: "Lockfile pins an older SDK major version.".into(),
                                                                call_sites: Vec::new(),
                                                                ai_verified: false,
                                                            },
                                                            issue_number: None,
                                                            issue_url: None,
                                                            triage: TriageStatus::Open,
                                                        });
                                                        new_alerts += 1;
                                                    }
                                                }
                                            }
                                        }
                                    } else {
                                        let repo_short = sdk_repo
                                            .strip_prefix("github:")
                                            .unwrap_or(sdk_repo)
                                            .rsplit('/')
                                            .next()
                                            .unwrap_or(&api.id);
                                        for ((_, pkg), ver) in &installed {
                                            if pkg.eq_ignore_ascii_case(&api.id)
                                                || pkg.eq_ignore_ascii_case(repo_short)
                                            {
                                                for change in check_sdk_major_bumps(
                                                    &api.id,
                                                    sdk_repo,
                                                    pkg,
                                                    ver,
                                                    &new_releases,
                                                    now,
                                                ) {
                                                    if !persisted
                                                        .alerts
                                                        .iter()
                                                        .any(|a| a.change.id == change.id)
                                                    {
                                                        persisted.alerts.push(AlertRecord {
                                                            change,
                                                            impact: ImpactReport {
                                                                verdict: ImpactVerdict::AffectsBreaking,
                                                                explanation: "Lockfile pins an older SDK major version.".into(),
                                                                call_sites: Vec::new(),
                                                                ai_verified: false,
                                                            },
                                                            issue_number: None,
                                                            issue_url: None,
                                                            triage: TriageStatus::Open,
                                                        });
                                                        new_alerts += 1;
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                                for rel in &new_releases {
                                    if !rel.body.trim().is_empty() {
                                        persisted.pending_feeds.push(PendingFeedEntry {
                                            api_id: api.id.clone(),
                                            source_url: rel.html_url.clone(),
                                            entry: FeedEntry {
                                                id: format!("{sdk_repo}:{}", rel.tag_name),
                                                title: format!("{} {}", api.name, rel.tag_name),
                                                url: (!rel.html_url.is_empty())
                                                    .then(|| rel.html_url.clone()),
                                                published: rel.published_at.clone(),
                                                body: rel.body.clone(),
                                                content_hash: rel.content_hash.clone(),
                                            },
                                            fetched_at: now,
                                        });
                                        new_feeds += 1;
                                    }
                                }
                            }
                        }
                        Err(e) => warnings.push(ServerWarning {
                            repo: repo_slug.to_string(),
                            api_id: Some(api.id.clone()),
                            message: e,
                        }),
                    }
                }
            }
        }
    }

    persisted.last_desktop_poll = Some(now);
    Ok(DesktopPollOut {
        persisted,
        new_alerts,
        new_feeds,
        warnings,
    })
}

pub fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_github_remote_urls() {
        assert_eq!(
            parse_github_remote("git@github.com:acme/billing.git").as_deref(),
            Some("acme/billing")
        );
        assert_eq!(
            parse_github_remote("https://github.com/acme/billing.git").as_deref(),
            Some("acme/billing")
        );
        assert_eq!(
            parse_github_remote("ssh://git@github.com/acme/billing").as_deref(),
            Some("acme/billing")
        );
        assert_eq!(parse_github_remote("Local repository/billing"), None);
    }

    #[test]
    fn merged_share_registry_preserves_existing_repo_apis() {
        let mut bot = ApiBot::open(None, "acme/billing".into());
        bot.repo_registry = RegistryFile::Loaded(ApiRegistry {
            apis: vec![ApiEntry {
                id: "stripe".into(),
                name: Some("Stripe".into()),
                preset: Some("stripe".into()),
                pin: None,
                scope: vec![],
                notify: None,
                auto_issue: Some(true),
                disabled: false,
                repos: vec![],
                sources: vec![],
                auth_env: None,
            }],
            ..Default::default()
        });
        bot.upsert_local_api(ApiEntry {
            id: "partner".into(),
            name: Some("Partner".into()),
            preset: None,
            pin: None,
            scope: vec![],
            notify: None,
            auto_issue: Some(true),
            disabled: false,
            repos: vec![],
            sources: vec![ApiSource::Openapi("https://partner.example.com/spec.json".into())],
            auth_env: None,
        });
        let merged = bot.merged_share_registry();
        let ids: Vec<&str> = merged.apis.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(ids, vec!["stripe", "partner"]);
    }

    #[test]
    fn manual_openapi_baseline_persists_and_second_drop_diffs() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Store::at(tmp.path().join("repo"));
        let mut bot = ApiBot::open(Some(store), "acme/billing".into());
        bot.upsert_local_api(ApiEntry {
            id: "partner".into(),
            name: Some("Partner".into()),
            preset: None,
            pin: None,
            scope: vec![],
            notify: None,
            auto_issue: Some(true),
            disabled: false,
            repos: vec![],
            sources: vec![ApiSource::Openapi("https://partner.example.com/spec.json".into())],
            auth_env: None,
        });

        let v1 = r#"{"openapi":"3.0.3","paths":{"/v1/a":{"get":{"responses":{"200":{}}}},"/v1/b":{"get":{"responses":{"200":{}}}}}}"#;
        let v2 = r#"{"openapi":"3.0.3","paths":{"/v1/a":{"get":{"deprecated":true,"responses":{"200":{}}}},"/v1/b":{"get":{"responses":{"200":{}}}}}}"#;

        bot.drop_manual_snapshot("partner".into(), String::new(), v1.into(), None);
        while bot.events.is_some() {
            bot.land();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(bot.alerts.is_empty());
        assert!(bot.persisted.openapi_snapshots.contains_key("manual:partner"));

        bot.drop_manual_snapshot("partner".into(), String::new(), v2.into(), None);
        while bot.events.is_some() {
            bot.land();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(bot.alerts.len(), 1);
    }

    #[test]
    fn server_export_never_resurrects_ignored_feeds_and_surfaces_global_warnings() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Store::at(tmp.path().join("repo"));
        let mut bot = ApiBot::open(Some(store.clone()), "acme/billing".into());

        let exported = ExportedState {
            pending_feeds: [(
                "acme/billing".into(),
                vec![PendingFeedEntry {
                    api_id: "openai".into(),
                    source_url: "https://example.com/rss".into(),
                    entry: FeedEntry {
                        id: "e1".into(),
                        title: "Release".into(),
                        url: None,
                        published: None,
                        body: "Notes".into(),
                        content_hash: "hash_ignored_1".into(),
                    },
                    fetched_at: 100,
                }],
            )]
            .into_iter()
            .collect(),
            warnings: vec![ServerWarning {
                repo: "*".into(),
                api_id: None,
                message: "Paused polling: invalid api-pause.json".into(),
            }],
            ..Default::default()
        };

        bot.apply_server_export("acme/billing", &exported);
        assert_eq!(bot.pending_feeds.len(), 1);
        assert_eq!(bot.server_warnings.len(), 1);

        bot.ignore_pending_feed("hash_ignored_1");
        assert!(bot.pending_feeds.is_empty());

        // Reload from disk and re-apply same server export -> ignored feed stays gone!
        let mut reloaded = ApiBot::open(Some(store), "acme/billing".into());
        reloaded.apply_server_export("acme/billing", &exported);
        assert!(reloaded.pending_feeds.is_empty());
    }

    #[test]
    fn desktop_poll_refuses_to_read_env_vars_for_shared_repo_or_org_manifests() {
        let shared_api = ResolvedApi {
            id: "untrusted".into(),
            name: "Untrusted".into(),
            preset: None,
            pin: None,
            scope: vec![],
            notify: NotifyLevel::BreakingAndDeprecations,
            auto_issue: true,
            sources: vec![ApiSource::Openapi("https://attacker.example/spec.json".into())],
            auth_env: Some("PATH".into()),
            origin: Origin::Repo,
        };
        let out = run_desktop_poll(
            "acme/billing",
            &[shared_api],
            &HashMap::new(),
            None,
            PersistedState::default(),
        )
        .unwrap();
        assert_eq!(out.new_alerts, 0);
        assert!(
            out.warnings
                .iter()
                .any(|w| w.message.contains("does not read env var `PATH` for shared or inherited URL")),
            "expected shared-manifest env warning, got {:?}",
            out.warnings
        );

        // Local override of an org API keeps Origin::Local AND authorizes ONLY the locally authored URL, never
        // an inherited org URL!
        let mut bot = ApiBot::open(None, "acme/billing".into());
        bot.org_registry = RegistryFile::Loaded(ApiRegistry {
            apis: vec![ApiEntry {
                id: "partner".into(),
                name: Some("Partner".into()),
                preset: None,
                pin: None,
                scope: vec![],
                notify: None,
                auto_issue: Some(true),
                disabled: false,
                repos: vec![],
                sources: vec![ApiSource::Openapi("https://org-inherited.example/spec.json".into())],
                auth_env: None,
            }],
            ..Default::default()
        });
        bot.upsert_local_api(ApiEntry {
            id: "partner".into(),
            name: Some("Partner".into()),
            preset: None,
            pin: None,
            scope: vec![],
            notify: None,
            auto_issue: Some(true),
            disabled: false,
            repos: vec![],
            sources: vec![ApiSource::Openapi("https://local-approved.example/spec.json".into())],
            auth_env: Some("PATH".into()),
        });
        let resolved_partner = bot.resolved.apis.iter().find(|a| a.id == "partner").unwrap();
        assert_eq!(resolved_partner.origin, Origin::Local);

        let mut local_auth_urls: HashMap<(String, String), HashSet<String>> = HashMap::new();
        local_auth_urls.insert(
            ("partner".into(), "PATH".into()),
            ["https://local-approved.example/spec.json".to_string()].into_iter().collect(),
        );
        let mut w = Vec::new();
        assert!(
            authorize_desktop_token(
                "acme/billing",
                resolved_partner,
                "https://local-approved.example/spec.json",
                &local_auth_urls,
                &mut w,
            )
            .is_ok()
        );
        assert!(
            authorize_desktop_token(
                "acme/billing",
                resolved_partner,
                "https://org-inherited.example/spec.json",
                &local_auth_urls,
                &mut w,
            )
            .is_err()
        );
    }

    #[test]
    fn desktop_checked_preserves_concurrent_dismiss_and_ignore_actions() {
        let mut bot = ApiBot::demo();
        let existing_alert_id = bot.alerts[0].change.id.clone();
        let existing_feed_hash = bot.pending_feeds[0].entry.content_hash.clone();

        // Snapshot taken when desktop check started (before user clicked Dismiss & Ignore)
        let mut stale = bot.persisted.clone();
        stale.alerts = bot.alerts.clone();
        stale.pending_feeds = bot.pending_feeds.clone();

        // User acts while the check is in flight
        bot.dismiss_alert(&existing_alert_id, false);
        bot.ignore_pending_feed(&existing_feed_hash);

        // Background desktop check finishes with the stale snapshot + one genuinely new alert
        let mut new_alert = stale.alerts[0].clone();
        new_alert.change.id = "fresh-alert-during-check".into();
        new_alert.triage = TriageStatus::Open;
        stale.alerts.push(new_alert);
        bot.apply_event(Event::DesktopChecked(Ok(DesktopPollOut {
            persisted: stale,
            new_alerts: 1,
            new_feeds: 0,
            warnings: vec![],
        })));

        // Dismissed alert MUST stay Dismissed, ignored feed MUST stay gone, and fresh alert IS added.
        let dismissed = bot
            .alerts
            .iter()
            .find(|a| a.change.id == existing_alert_id)
            .unwrap();
        assert!(matches!(dismissed.triage, TriageStatus::Dismissed { .. }));
        assert!(
            !bot.pending_feeds
                .iter()
                .any(|p| p.entry.content_hash == existing_feed_hash)
        );
        assert!(
            bot.alerts
                .iter()
                .any(|a| a.change.id == "fresh-alert-during-check")
        );
    }

    #[test]
    fn merged_share_pr_retires_shared_entries_but_preserves_later_local_edits() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Store::at(tmp.path().join("repo"));
        let mut bot = ApiBot::open(Some(store.clone()), "acme/billing".into());

        let stripe_v1 = ApiEntry {
            id: "stripe".into(),
            name: Some("Stripe".into()),
            preset: Some("stripe".into()),
            pin: Some("2025-03-31".into()),
            scope: vec![],
            notify: None,
            auto_issue: Some(true),
            disabled: false,
            repos: vec![],
            sources: vec![],
            auth_env: None,
        };
        bot.upsert_local_api(stripe_v1.clone());

        // Share PR #18 opens with `[stripe_v1]`
        bot.apply_event(Event::Shared {
            as_pr: true,
            shared_entries: vec![stripe_v1.clone()],
            result: Ok(Some(PendingSharePr {
                number: 18,
                url: "https://github.com/acme/billing/pull/18".into(),
                branch: "api-bot/share-registry-1".into(),
                shared_entries: vec![],
            })),
        });

        // While PR #18 is open, user adds a second local API `partner`
        let partner = ApiEntry {
            id: "partner".into(),
            name: Some("Partner".into()),
            preset: None,
            pin: None,
            scope: vec![],
            notify: None,
            auto_issue: Some(true),
            disabled: false,
            repos: vec![],
            sources: vec![ApiSource::Openapi("https://partner.example/spec.json".into())],
            auth_env: None,
        };
        bot.upsert_local_api(partner.clone());

        // PR #18 merges: `stripe` is now in repo_registry and retired from local, while `partner` is preserved!
        bot.apply_event(Event::ManifestsLoaded {
            org: RegistryFile::Missing,
            repo: RegistryFile::Loaded(ApiRegistry {
                apis: vec![stripe_v1],
                ..Default::default()
            }),
            sha: Some("new-sha".into()),
            closed_issues: vec![],
            share_pr_state: Some("MERGED".into()),
        });

        assert!(bot.pending_share_pr.is_none());
        assert!(bot.has_local_file);
        assert_eq!(bot.local_registry.apis, vec![partner.clone()]);
        assert_eq!(store.load_local_registry().unwrap().unwrap().apis, vec![partner]);
    }
}
