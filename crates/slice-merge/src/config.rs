//! The App's config file: which App it is, where its key and state live, how often it polls, and the optional Jev
//! key and webhook listener.
//!
//! ```json
//! { "app_id": 123456, "key_path": "/home/u/.config/slice-merge/app.pem" }
//! ```
//!
//! Every other field has a default (see [`Config`]). The file holds paths, never secrets: the App's key, the Jev key
//! and the webhook secret each live in their own file that only the service user can read ([`read_private`]).

use serde::Deserialize;
use slice_core::merge_app::AppName;
use std::path::{Path, PathBuf};

#[cfg(test)]
mod tests;

/// GitHub's API.
pub const API_URL: &str = "https://api.github.com";
/// Typesafe's API, where Jev runs.
pub const JEV_URL: &str = "https://api.typesafe.ai";
/// Seconds between polls when the config doesn't say.
pub const INTERVAL_SECS: u64 = 30;

/// The parsed config file.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// The GitHub App's ID.
    pub app_id: u64,
    /// The App's private key (PEM), mode 0600.
    pub key_path: PathBuf,
    /// Where pause, the decision log and the Jev cache live. Default: `$XDG_STATE_HOME/slice-merge`, else
    /// `~/.local/state/slice-merge`.
    #[serde(default = "default_state_dir")]
    pub state_dir: PathBuf,
    /// Seconds between polls. Default 30.
    #[serde(default = "default_interval")]
    pub interval_secs: u64,
    /// GitHub's API base URL. Default `https://api.github.com`.
    #[serde(default = "default_api_url")]
    pub api_url: String,
    /// The App's Typesafe key for Jev, mode 0600. Absent or unreadable: Jev conditions wait with "Jev isn't set up
    /// on the server".
    #[serde(default)]
    pub jev_key_path: Option<PathBuf>,
    /// Typesafe's API base URL. Default `https://api.typesafe.ai`.
    #[serde(default = "default_jev_url")]
    pub jev_url: String,
    /// Webhook deliveries. Absent: polling only.
    #[serde(default)]
    pub webhook: Option<Webhook>,
}

/// Where webhook deliveries arrive.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Webhook {
    /// The address to listen on, such as `127.0.0.1:8787` behind a reverse proxy.
    pub listen: String,
    /// The webhook secret GitHub signs deliveries with, mode 0600.
    pub secret_path: PathBuf,
}

pub(crate) fn default_state_dir() -> PathBuf {
    match std::env::var_os("XDG_STATE_HOME").filter(|v| !v.is_empty()) {
        Some(dir) => PathBuf::from(dir).join("slice-merge"),
        None => home().join(".local/state/slice-merge"),
    }
}

/// One App's state folder, which `install` writes into its config: `<default state folder>/apps/<app>`.
pub fn app_state_dir(app: &AppName) -> PathBuf {
    default_state_dir().join("apps").join(app.as_str())
}

fn default_interval() -> u64 {
    INTERVAL_SECS
}

fn default_api_url() -> String {
    API_URL.to_string()
}

fn default_jev_url() -> String {
    JEV_URL.to_string()
}

fn home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}

/// The config file to read, in order: `explicit` (`--config`); `app`'s, `<root>/apps/<app>/config.json`
/// ([`app_dir`]); `$SLICE_MERGE_CONFIG`; the only App's when [`apps`] finds exactly one; else
/// `<root>/config.json` (a hand-made single-App setup, as before). With several Apps and no `app`: an error naming
/// them and `--app <name>`. `<root>` is [`root`].
pub fn path(explicit: Option<&Path>, app: Option<&AppName>) -> Result<PathBuf, String> {
    if let Some(p) = explicit {
        return Ok(p.to_path_buf());
    }
    if let Some(app) = app {
        let path = app_dir(app).join("config.json");
        if path.is_file() {
            return Ok(path);
        }
        return Err(match apps().as_slice() {
            [] => {
                format!("There's no merge App named {app} on this server, and none is installed.")
            }
            apps => format!(
                "There's no merge App named {app} on this server. Its Apps are: {}.",
                names(apps)
            ),
        });
    }
    if let Some(p) = std::env::var_os("SLICE_MERGE_CONFIG").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(p));
    }
    match apps().as_slice() {
        [] => Ok(root().join("config.json")),
        [only] => Ok(app_dir(only).join("config.json")),
        apps => Err(format!(
            "This server runs several merge Apps ({}); pick one with --app <name>.",
            names(apps)
        )),
    }
}

fn names(apps: &[AppName]) -> String {
    apps.iter()
        .map(AppName::as_str)
        .collect::<Vec<_>>()
        .join(", ")
}

/// `$XDG_CONFIG_HOME/slice-merge`, else `~/.config/slice-merge`.
pub fn root() -> PathBuf {
    match std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        Some(dir) => PathBuf::from(dir).join("slice-merge"),
        None => home().join(".config/slice-merge"),
    }
}

/// One App's folder: `<root>/apps/<app>`, holding `config.json`, `app.pem` and `webhook-secret`.
pub fn app_dir(app: &AppName) -> PathBuf {
    root().join("apps").join(app.as_str())
}

/// The Apps installed here: every `<root>/apps/<name>` with a `config.json`, sorted.
pub fn apps() -> Vec<AppName> {
    apps_in(&root().join("apps"))
}

/// The folders in `dir` named like an App that hold a `config.json`, sorted.
fn apps_in(dir: &Path) -> Vec<AppName> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut apps: Vec<AppName> = entries
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let app = AppName::parse(entry.file_name().to_str()?).ok()?;
            entry.path().join("config.json").is_file().then_some(app)
        })
        .collect();
    apps.sort();
    apps
}

/// Reads and checks the config at `path`. The error names the file and what's wrong with it.
pub fn load(path: &Path) -> Result<Config, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("Can't read the config file {}: {e}", path.display()))?;
    parse(&text).map_err(|e| format!("The config file {} is invalid: {e}", path.display()))
}

/// Parses config JSON (a leading byte order mark is skipped). `api_url` and `jev_url` must be `https://`, except on
/// this machine (`127.0.0.1`, `[::1]`, `localhost`), since the token and the Typesafe key travel to them.
pub fn parse(text: &str) -> Result<Config, String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let config: Config = serde_json::from_str(text).map_err(|e| e.to_string())?;
    if config.interval_secs == 0 {
        return Err("interval_secs must be at least 1".into());
    }
    for (field, url) in [("api_url", &config.api_url), ("jev_url", &config.jev_url)] {
        if !safe_url(url) {
            return Err(format!(
                "{field} must start with https:// (plain http:// only for 127.0.0.1, [::1] or localhost), not {url:?}"
            ));
        }
    }
    Ok(config)
}

/// `https://...`, or `http://` to a loopback host.
fn safe_url(url: &str) -> bool {
    let scheme = |s: &str| {
        url.get(..s.len())
            .is_some_and(|p| p.eq_ignore_ascii_case(s))
    };
    if scheme("https://") {
        return url.len() > "https://".len();
    }
    if !scheme("http://") {
        return false;
    }
    let authority = url["http://".len()..]
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default();
    if authority.contains('@') {
        return false;
    }
    let host = match authority.strip_prefix('[') {
        Some(rest) => match rest.split_once(']') {
            Some((ip, port)) if port.is_empty() || port.starts_with(':') => ip,
            _ => return false,
        },
        None => authority.split(':').next().unwrap_or_default(),
    };
    ["127.0.0.1", "::1", "localhost"]
        .iter()
        .any(|h| host.eq_ignore_ascii_case(h))
}

/// The text of the private file at `path` ([`private`]). The error names the path, never the contents.
pub fn read_private(path: &Path) -> Result<String, String> {
    private(path)?;
    std::fs::read_to_string(path).map_err(|e| format!("Can't read {}: {e}", path.display()))
}

/// Ok when `path` is a file only its owner can read or write. Otherwise a message naming the path and the fix; never
/// the file's contents.
pub fn private(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    let meta =
        std::fs::metadata(path).map_err(|e| format!("Can't read {}: {e}", path.display()))?;
    if !meta.is_file() {
        return Err(format!("{} isn't a file", path.display()));
    }
    if meta.permissions().mode() & 0o077 != 0 {
        return Err(format!(
            "{} can be read by other users. Run: chmod 600 {}",
            path.display(),
            path.display()
        ));
    }
    Ok(())
}
