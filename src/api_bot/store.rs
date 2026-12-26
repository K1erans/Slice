//! Per-repository persistence for API Bot under `<config dir>/api-bot/<location_key>/`.
//!
//! Files stored privately (mode `0600`, atomic rename):
//! - `apis.yml` — device-local API registry (created before "Share with repository").
//! - `state.json` — persisted alerts, local triage, snapshots, seen feed watermarks, pending share PR, and HTTP
//!   cache headers for desktop fallback polling.

use crate::local::Location;
use crate::remote::api_app::PendingFeedEntry;
use serde::{Deserialize, Serialize};
use slice_core::api_bot::{
    AlertRecord, ApiEntry, ApiRegistry, CanonicalSpec, SuspiciousDrop, parse_registry, to_yaml,
};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

/// One open "Share with repository" pull request that keeps local `apis.yml` active until merged.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingSharePr {
    pub number: u64,
    pub url: String,
    pub branch: String,
    /// Snapshot of the local entries submitted in this PR so merging retires only what was shared and preserves
    /// any later local edits or additions.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shared_entries: Vec<ApiEntry>,
}

/// Conditional HTTP metadata cached for desktop fallback polling.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopHttpCache {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub etag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_modified: Option<String>,
}

/// Persisted per-repo API Bot state (`state.json`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersistedState {
    #[serde(default)]
    pub alerts: Vec<AlertRecord>,
    #[serde(default)]
    pub pending_feeds: Vec<PendingFeedEntry>,
    /// Content hashes of prose feed entries already ignored or AI-extracted locally so server exports never
    /// resurrect them.
    #[serde(default)]
    pub handled_feeds: HashSet<String>,
    #[serde(default)]
    pub openapi_snapshots: BTreeMap<String, CanonicalSpec>,
    #[serde(default)]
    pub seen_feeds: BTreeMap<String, HashSet<String>>,
    #[serde(default)]
    pub held_drops: BTreeMap<String, SuspiciousDrop>,
    /// Held candidate snapshots for desktop-mode drops so confirming applies the diff immediately.
    #[serde(default)]
    pub held_drop_specs: BTreeMap<String, CanonicalSpec>,
    /// Source keys explicitly confirmed for desktop-mode >50% drop bypass on the next diff.
    #[serde(default)]
    pub allow_drop_once: HashSet<String>,
    #[serde(default)]
    pub http_cache: BTreeMap<String, DesktopHttpCache>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_share_pr: Option<PendingSharePr>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_desktop_poll: Option<i64>,
}

#[derive(Clone, Debug)]
pub struct Store {
    dir: PathBuf,
}

impl Store {
    pub fn new(config_dir: &Path, location: &Location) -> Self {
        Self {
            dir: config_dir
                .join("api-bot")
                .join(crate::jobs::location_key(location)),
        }
    }

    #[cfg(test)]
    pub fn at(dir: PathBuf) -> Self {
        Self { dir }
    }

    pub fn load_local_registry(&self) -> Result<Option<ApiRegistry>, String> {
        let path = self.dir.join("apis.yml");
        match std::fs::read_to_string(&path) {
            Ok(text) => parse_registry(&text)
                .map(Some)
                .map_err(|e| format!("Local apis.yml line {}: {}", e.line, e.message)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(format!("Can't read {}: {e}", path.display())),
        }
    }

    pub fn save_local_registry(&self, registry: &ApiRegistry) -> Result<(), String> {
        let yaml = to_yaml(registry);
        crate::private_file::write(&self.dir.join("apis.yml"), yaml.as_bytes())
            .map_err(|e| format!("Can't save local apis.yml: {e}"))
    }

    pub fn remove_local_registry(&self) -> Result<(), String> {
        let path = self.dir.join("apis.yml");
        match std::fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(format!("Can't remove local apis.yml: {e}")),
        }
    }

    pub fn load_state(&self) -> PersistedState {
        let path = self.dir.join("state.json");
        std::fs::read_to_string(&path)
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default()
    }

    pub fn save_state(&self, state: &PersistedState) -> Result<(), String> {
        let bytes = serde_json::to_vec(state).map_err(|e| e.to_string())?;
        crate::private_file::write(&self.dir.join("state.json"), &bytes)
            .map_err(|e| format!("Can't save API Bot state: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use slice_core::api_bot::{ApiEntry, ApiSource};

    #[test]
    fn round_trips_local_registry_and_state_privately() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Store::at(tmp.path().join("repo"));
        assert_eq!(store.load_local_registry().unwrap(), None);

        let mut reg = ApiRegistry::default();
        reg.apis.push(ApiEntry {
            id: "stripe".into(),
            name: Some("Stripe".into()),
            preset: Some("stripe".into()),
            pin: Some("2025-03-31.basil".into()),
            scope: vec!["src/billing/**".into()],
            notify: None,
            auto_issue: Some(true),
            disabled: false,
            repos: vec![],
            sources: vec![ApiSource::Openapi("https://example.com/spec.json".into())],
            auth_env: None,
        });
        store.save_local_registry(&reg).unwrap();
        assert_eq!(store.load_local_registry().unwrap(), Some(reg.clone()));

        let state = PersistedState {
            pending_share_pr: Some(PendingSharePr {
                number: 18,
                url: "https://github.com/acme/billing/pull/18".into(),
                branch: "api-bot/share-registry".into(),
                shared_entries: reg.apis.clone(),
            }),
            ..Default::default()
        };
        store.save_state(&state).unwrap();
        assert_eq!(store.load_state(), state);
    }
}
