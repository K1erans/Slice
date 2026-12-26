//! `slice-api`'s config file (`config.json`).

use crate::SPEC;
use serde::Deserialize;
use slice_core::merge_app::AppName;
use std::path::{Path, PathBuf};

/// GitHub's API.
pub const API_URL: &str = "https://api.github.com";
/// Default seconds between polls (6 hours).
pub const INTERVAL_SECS: u64 = 6 * 3600;

/// Parsed `config.json` for one `slice-api` App.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub app_id: u64,
    pub key_path: PathBuf,
    #[serde(default = "default_state_dir")]
    pub state_dir: PathBuf,
    #[serde(default = "default_interval")]
    pub interval_secs: u64,
    #[serde(default = "default_api_url")]
    pub api_url: String,
    /// Optional `secrets.env` path (mode `0600`) holding `auth_env` tokens for private spec URLs.
    #[serde(default)]
    pub secrets_path: Option<PathBuf>,
    /// Allow fetching `http://` / loopback external spec URLs (for local tests only; defaults to `false`).
    #[serde(default)]
    pub allow_loopback: bool,
}

impl Config {
    /// Effective `secrets.env` path: configured path, else `secrets.env` beside `key_path`.
    pub fn effective_secrets_path(&self) -> PathBuf {
        self.secrets_path.clone().unwrap_or_else(|| {
            self.key_path
                .parent()
                .unwrap_or_else(|| Path::new("."))
                .join("secrets.env")
        })
    }
}

pub fn default_state_dir() -> PathBuf {
    slice_app_kit::paths::default_state_dir(&SPEC)
}

pub fn app_dir(app: &AppName) -> PathBuf {
    slice_app_kit::paths::app_dir(&SPEC, app)
}

pub fn apps() -> Vec<AppName> {
    slice_app_kit::paths::apps(&SPEC)
}

pub fn path(explicit: Option<&Path>, app: Option<&AppName>) -> Result<PathBuf, String> {
    slice_app_kit::paths::config_path(&SPEC, explicit, app)
}

fn default_interval() -> u64 {
    INTERVAL_SECS
}

fn default_api_url() -> String {
    API_URL.to_string()
}

pub fn load(path: &Path) -> Result<Config, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("Can't read the config file {}: {e}", path.display()))?;
    parse(&text).map_err(|e| format!("The config file {} is invalid: {e}", path.display()))
}

pub fn parse(text: &str) -> Result<Config, String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let config: Config = serde_json::from_str(text).map_err(|e| e.to_string())?;
    if config.interval_secs == 0 {
        return Err("interval_secs must be at least 1".into());
    }
    if !slice_app_kit::fs::safe_url(&config.api_url) {
        return Err(format!(
            "api_url must start with https:// (plain http:// only for 127.0.0.1, [::1] or localhost), not {:?}",
            config.api_url
        ));
    }
    Ok(config)
}
