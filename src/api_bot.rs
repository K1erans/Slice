//! Repository-scoped API Bot state (`State.api_bot`): local + org/repo manifest resolution, alerts, pending
//! prose RSS entries, held suspicious OpenAPI drops, org blast radius, background discovery, desktop fallback
//! polling, manual snapshot drops, quote-verified AI prose extraction, hybrid `file:line` impact mapping,
//! GitHub Issue sync/actions, and "Share with repository" PR/commit flows.

pub mod ai_jobs;
pub mod fetch;
pub mod gh;
pub mod store;

use crate::api_bot::ai_jobs::AiRunner;
use crate::api_bot::gh::OrgRepoImpact;
use crate::api_bot::store::{PersistedState, PendingSharePr, Store};
use crate::remote::api_app::{ExportedState, PendingFeedEntry, ServerWarning};
use crate::state::State;
use slice_core::api_bot::feeds::{
    FeedEntry, dedupe_entries, parse_rss_or_atom,
};
use slice_core::api_bot::{
    AlertRecord, ApiChange, ApiEntry, ApiRegistry, ApiSource, CallSite, ChangeKind, Detection,
    DiffOutcome, DiscoveredApi, Evidence, ImpactReport, ImpactVerdict, NotifyLevel, Origin,
    RegistryFile, ResolvedApi, ResolvedRegistry, SuspiciousDrop, TriageStatus, diff_openapi,
    discover_from_tree, parse_openapi, resolve, search_tree, to_yaml,
};
use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{SystemTime, UNIX_EPOCH};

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
    events: Option<Receiver<Event>>,
}

enum Event {
    ManifestsLoaded {
        org: RegistryFile,
        repo: RegistryFile,
        sha: Option<String>,
        closed_issues: Vec<u64>,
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
        result: Result<Option<PendingSharePr>, String>,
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
    SuspiciousDrop(String, SuspiciousDrop),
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
            events: None,
        }
    }

    pub fn recompute_resolved(&mut self) {
        let local_file = if self.has_local_file && !self.local_registry.apis.is_empty() {
            RegistryFile::Loaded(self.local_registry.clone())
        } else {
            RegistryFile::Missing
        };
        let (effective_repo, origin) = match (&self.repo_registry, &local_file) {
            (RegistryFile::Loaded(r), RegistryFile::Loaded(l)) => {
                // Local apis.yml overrides/adds while pending share PR is open.
                let mut merged = r.clone();
                for entry in &l.apis {
                    if let Some(pos) = merged.apis.iter().position(|a| a.id == entry.id) {
                        merged.apis[pos] = entry.clone();
                    } else {
                        merged.apis.push(entry.clone());
                    }
                }
                (RegistryFile::Loaded(merged), Origin::Local)
            }
            (RegistryFile::Loaded(_), _) => (self.repo_registry.clone(), Origin::Repo),
            (_, RegistryFile::Loaded(_)) => (local_file, Origin::Local),
            (RegistryFile::Broken(e), _) => (RegistryFile::Broken(e.clone()), Origin::Repo),
            _ => (RegistryFile::Missing, Origin::Local),
        };
        self.resolved = resolve(&self.org_registry, &effective_repo, &self.repo_slug, origin);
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
    /// on a worker thread.
    pub fn load_github_manifests(&mut self) {
        if cfg!(test) || self.events.is_some() || slice_core::merge_app::RepoName::parse(&self.repo_slug).is_err() {
            return;
        }
        let repo = self.repo_slug.clone();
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
            let _ = tx.send(Event::ManifestsLoaded {
                org,
                repo: repo_reg,
                sha,
                closed_issues,
            });
        });
        self.events = Some(rx);
    }

    /// Scans `local_root` deterministically for external API SDKs, lockfiles, and `.env.example` hints.
    pub fn start_scan(&mut self, local_root: PathBuf) {
        if self.busy.is_some() {
            return;
        }
        self.busy = Some(Busy::Scanning);
        self.last_error = None;
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let found = discover_from_tree(&local_root);
            let _ = tx.send(Event::Scanned(found));
        });
        self.events = Some(rx);
    }

    /// Runs a desktop fallback check across all resolved APIs (OpenAPI + RSS + Day-0 baseline).
    pub fn start_desktop_check(&mut self, local_root: Option<PathBuf>) {
        if self.busy.is_some() {
            return;
        }
        self.busy = Some(Busy::Checking);
        self.last_error = None;
        let apis = self.resolved.apis.clone();
        let mut persisted = self.persisted.clone();
        persisted.alerts = self.alerts.clone();
        persisted.pending_feeds = self.pending_feeds.clone();
        let repo_slug = self.repo_slug.clone();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let res = run_desktop_poll(&repo_slug, &apis, local_root.as_deref(), persisted);
            let _ = tx.send(Event::DesktopChecked(res));
        });
        self.events = Some(rx);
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
        self.busy = Some(Busy::ExtractingProse(pf.api_id.clone()));
        self.last_error = None;
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let cancel = Arc::new(AtomicBool::new(false));
            let res = ai_jobs::extract_prose_changes(
                &runner,
                &pf.api_id,
                "Changelog RSS",
                &pf.entry,
                unix_now(),
                &cancel,
            );
            let _ = tx.send(Event::ProseExtracted {
                feed_hash,
                result: res,
            });
        });
        self.events = Some(rx);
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
        self.busy = Some(Busy::MappingImpact(change_id.clone()));
        self.last_error = None;
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let cancel = Arc::new(AtomicBool::new(false));
            let res = ai_jobs::map_impact(
                &runner,
                local_root.as_deref(),
                &api,
                &alert.change,
                &cancel,
            );
            let _ = tx.send(Event::ImpactMapped {
                change_id,
                result: res,
            });
        });
        self.events = Some(rx);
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
        self.busy = Some(Busy::Checking);
        let mut persisted = self.persisted.clone();
        persisted.alerts = self.alerts.clone();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let now = unix_now();
            let res = match parse_openapi(&content) {
                Ok(new_spec) => {
                    let key = format!("manual:{api_id}");
                    if let Some(old) = persisted.openapi_snapshots.get(&key).cloned() {
                        match diff_openapi(&api_id, "Manual snapshot", &old, &new_spec, now, false)
                        {
                            DiffOutcome::SuspiciousDrop(drop) => {
                                Ok(ManualOutcome::SuspiciousDrop(api_id, drop))
                            }
                            DiffOutcome::Changes(changes) => {
                                persisted.openapi_snapshots.insert(key, new_spec);
                                let mut added = 0;
                                for c in changes {
                                    if !matches_notify(api.notify, c.kind) {
                                        continue;
                                    }
                                    let hits = local_root
                                        .as_deref()
                                        .map(|r| search_tree(r, &c.targets, &api.scope))
                                        .unwrap_or_default();
                                    let verdict = if hits.is_empty() && local_root.is_some() {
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
                    // Not an OpenAPI spec -> treat as partner release notes / changelog prose!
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
            let _ = tx.send(Event::ManualSnapshot(res));
        });
        self.events = Some(rx);
    }

    /// Files a GitHub Issue on `self.repo_slug` for `change_id`.
    pub fn start_create_issue(&mut self, change_id: String) {
        if self.busy.is_some() {
            return;
        }
        let Some(alert) = self.alerts.iter().find(|a| a.change.id == change_id).cloned() else {
            return;
        };
        let api_name = self
            .resolved
            .apis
            .iter()
            .find(|a| a.id == alert.change.api_id)
            .map(|a| a.name.clone())
            .unwrap_or_else(|| alert.change.api_id.clone());
        let repo = self.repo_slug.clone();
        self.busy = Some(Busy::IssueAction);
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let res = gh::create_issue(&repo, &api_name, &alert.change, &alert.impact);
            let _ = tx.send(Event::IssueCreated {
                change_id,
                result: res,
            });
        });
        self.events = Some(rx);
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
        let api_name = self
            .resolved
            .apis
            .iter()
            .find(|a| a.id == alert.change.api_id)
            .map(|a| a.name.clone())
            .unwrap_or_else(|| alert.change.api_id.clone());
        let repo = self.repo_slug.clone();
        self.busy = Some(Busy::IssueAction);
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let res =
                gh::post_call_sites_comment(&repo, num, &api_name, &alert.impact).map(|()| num);
            let _ = tx.send(Event::IssueCommented(res));
        });
        self.events = Some(rx);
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
            if self.busy.is_some() {
                return;
            }
            let repo = self.repo_slug.clone();
            let cid = change_id.to_string();
            self.busy = Some(Busy::IssueAction);
            let (tx, rx) = mpsc::channel();
            std::thread::spawn(move || {
                let res = gh::close_issue(&repo, num);
                let _ = tx.send(Event::IssueClosed {
                    change_id: cid,
                    issue_number: num,
                    result: res,
                });
            });
            self.events = Some(rx);
        }
    }

    /// Shares local `apis.yml` merged with any existing `.github/slice-apis.yml` via direct commit or pull request.
    pub fn start_share(&mut self, as_pr: bool) {
        if self.busy.is_some() {
            return;
        }
        let yaml = to_yaml(&self.merged_share_registry());
        let repo = self.repo_slug.clone();
        let sha = self.repo_manifest_sha.clone();
        self.busy = Some(Busy::Sharing);
        self.last_error = None;
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let res = gh::share_manifest(&repo, &yaml, sha.as_deref(), as_pr);
            let _ = tx.send(Event::Shared { as_pr, result: res });
        });
        self.events = Some(rx);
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

    pub fn land(&mut self) -> bool {
        let Some(rx) = &self.events else { return false };
        let event = match rx.try_recv() {
            Ok(ev) => ev,
            Err(TryRecvError::Empty) => return false,
            Err(TryRecvError::Disconnected) => {
                self.events = None;
                self.busy = None;
                return true;
            }
        };
        self.events = None;
        self.busy = None;
        match event {
            Event::ManifestsLoaded {
                org,
                repo,
                sha,
                closed_issues,
            } => {
                self.org_registry = org;
                self.repo_registry = repo;
                self.repo_manifest_sha = sha;
                // If shared PR merged and .github/slice-apis.yml is now loaded, clear pending PR badge.
                if matches!(self.repo_registry, RegistryFile::Loaded(_))
                    && self.pending_share_pr.is_some()
                {
                    self.pending_share_pr = None;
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
                self.persisted = out.persisted;
                self.alerts = self.persisted.alerts.clone();
                self.pending_feeds = self.persisted.pending_feeds.clone();
                self.held_drops = self.persisted.held_drops.clone();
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
                                    ai_verified: true,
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
            Event::Shared { as_pr, result } => match result {
                Ok(Some(pr)) => {
                    self.last_notice = Some(format!("Opened pull request #{}.", pr.number));
                    self.pending_share_pr = Some(pr);
                    self.save_persisted();
                }
                Ok(None) => {
                    if !as_pr {
                        self.repo_registry = RegistryFile::Loaded(self.merged_share_registry());
                        self.has_local_file = false;
                        if let Some(st) = &self.store {
                            let _ = st.remove_local_registry();
                        }
                        self.recompute_resolved();
                        self.last_notice = Some("Committed .github/slice-apis.yml.".into());
                        self.save_persisted();
                    }
                }
                Err(e) => self.last_error = Some(e),
            },
            Event::ManualSnapshot(Ok(outcome)) => match outcome {
                ManualOutcome::OpenapiBaseline { api_id, persisted } => {
                    self.persisted = persisted;
                    self.last_notice = Some(format!(
                        "Saved baseline OpenAPI snapshot for {api_id}. Drop a newer spec later to diff."
                    ));
                    self.save_persisted();
                }
                ManualOutcome::OpenapiChanges { persisted, added } => {
                    self.persisted = persisted;
                    self.alerts = self.persisted.alerts.clone();
                    self.last_notice = Some(format!("Manual OpenAPI diff found {added} change(s)."));
                    self.save_persisted();
                }
                ManualOutcome::SuspiciousDrop(api_id, drop) => {
                    self.held_drops.insert(api_id, drop);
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
        true
    }
}

pub fn poll(s: &mut State, now: f64, tx: &mut rune::Tx) -> bool {
    if let Some(slug) = github_repo(s) {
        s.api_bot.sync_repo_slug(slug);
    }
    let changed = s.api_bot.land();
    if s.api_bot.events.is_some() {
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

fn run_desktop_poll(
    repo_slug: &str,
    apis: &[ResolvedApi],
    local_root: Option<&std::path::Path>,
    mut persisted: PersistedState,
) -> Result<DesktopPollOut, String> {
    let now = unix_now();
    let mut new_alerts = 0usize;
    let mut new_feeds = 0usize;
    let mut warnings = Vec::new();

    for api in apis {
        let token = api
            .auth_env
            .as_deref()
            .and_then(|name| std::env::var(name).ok());
        for source in &api.sources {
            match source {
                ApiSource::Openapi(url) => {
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
                                        match diff_openapi(
                                            &api.id,
                                            "OpenAPI",
                                            &old,
                                            &new_spec,
                                            now,
                                            false,
                                        ) {
                                            DiffOutcome::SuspiciousDrop(drop) => {
                                                persisted.held_drops.insert(api.id.clone(), drop);
                                            }
                                            DiffOutcome::Changes(changes) => {
                                                persisted.held_drops.remove(&api.id);
                                                persisted.openapi_snapshots.insert(key, new_spec);
                                                for c in changes {
                                                    if !matches_notify(api.notify, c.kind) {
                                                        continue;
                                                    }
                                                    let hits = local_root
                                                        .map(|r| search_tree(r, &c.targets, &api.scope))
                                                        .unwrap_or_default();
                                                    let verdict = if local_root.is_some()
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
                ApiSource::GitSpec(_) | ApiSource::SdkReleases(_) => {}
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
}
