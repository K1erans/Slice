//! Private `secrets.env` storage (mode `0600`) and optional host/repo scopes (`secrets-scope.json`, mode `0600`)
//! for `auth_env` tokens on the server.
//!
//! Secret values never appear in logs, error messages, or command-line arguments: `slice-api secret set <NAME>
//! [--host <host>] [--repo <owner/name>]` reads the token from stdin and atomically rewrites `secrets.env` under
//! an advisory `secrets.lock`.

use serde::{Deserialize, Serialize};
use slice_app_kit::fs::{create_dir, read_private, replace};
use slice_core::api_bot::valid_auth_env;
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

/// Optional host and repository allowlist bound to a server secret so an untrusted repository manifest can never
/// redirect another API's secret to an attacker-controlled host.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretScope {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
}

fn scope_path(path: &Path) -> PathBuf {
    path.with_extension("scopes.json")
}

/// Loads all `NAME=VALUE` pairs from `path` (checking mode `0600`). Missing file -> empty map.
pub fn load(path: &Path) -> Result<BTreeMap<String, String>, String> {
    if !path.exists() {
        return Ok(BTreeMap::new());
    }
    let text = read_private(path)?;
    let mut map = BTreeMap::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = trimmed.split_once('=') {
            let k = k.trim();
            if valid_auth_env(k) {
                map.insert(k.to_string(), v.trim().to_string());
            }
        }
    }
    Ok(map)
}

/// Loads optional host/repo scopes associated with secrets stored at `path`.
pub fn load_scopes(path: &Path) -> BTreeMap<String, SecretScope> {
    let sp = scope_path(path);
    if !sp.exists() {
        return BTreeMap::new();
    }
    read_private(&sp)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

/// Dedicated advisory lock for `secrets.env` so concurrent `secret set` calls never lose updates.
fn lock_secrets(path: &Path) -> Result<std::fs::File, String> {
    if let Some(parent) = path.parent() {
        create_dir(parent)
            .map_err(|e| format!("Can't create folder {}: {e}", parent.display()))?;
    }
    let lock_path = path.with_extension("lock");
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&lock_path)
        .map_err(|e| format!("Can't open {}: {e}", lock_path.display()))?;
    file.lock()
        .map_err(|e| format!("Can't lock {}: {e}", lock_path.display()))?;
    Ok(file)
}

/// Sets `name` to `value` in `path` (mode `0600`) without an explicit host/repo scope (org-manifest only).
pub fn set(path: &Path, name: &str, value: &str) -> Result<(), String> {
    set_scoped(path, name, value, None, None)
}

/// Sets `name` to `value` in `path` (mode `0600`), optionally binding it to an allowed `host` (e.g.
/// `docs.partner.com` or `127.0.0.1:8080`) and/or `repo` (`owner/name`).
pub fn set_scoped(
    path: &Path,
    name: &str,
    value: &str,
    host: Option<&str>,
    repo: Option<&str>,
) -> Result<(), String> {
    let name = name.trim();
    if !valid_auth_env(name) {
        return Err(format!(
            "Invalid secret name `{name}` (use uppercase letters, digits, and `_`, e.g. ACME_DOCS_TOKEN)."
        ));
    }
    let value = value.trim_end_matches(['\r', '\n']);
    if value.is_empty() || value.contains(['\n', '\r']) {
        return Err(format!("Secret value for {name} must be a single non-empty line."));
    }
    let clean_host = host
        .map(str::trim)
        .filter(|h| !h.is_empty())
        .map(|h| {
            h.split_once("://")
                .map(|(_, rest)| rest)
                .unwrap_or(h)
                .split(['/', '?', '#'])
                .next()
                .unwrap_or("")
                .to_ascii_lowercase()
        })
        .filter(|h| !h.is_empty());
    let clean_repo = repo
        .map(str::trim)
        .filter(|r| !r.is_empty())
        .map(str::to_string);

    let _lock = lock_secrets(path)?;
    let mut map = load(path)?;
    map.insert(name.to_string(), value.to_string());
    let mut text = String::new();
    for (k, v) in &map {
        text.push_str(k);
        text.push('=');
        text.push_str(v);
        text.push('\n');
    }
    replace(path, text.as_bytes())
        .map_err(|e: io::Error| format!("Can't write secrets file {}: {e}", path.display()))?;

    let mut scopes = load_scopes(path);
    if clean_host.is_some() || clean_repo.is_some() {
        scopes.insert(
            name.to_string(),
            SecretScope {
                host: clean_host,
                repo: clean_repo,
            },
        );
    } else {
        scopes.remove(name);
    }
    let sp = scope_path(path);
    let scope_bytes = serde_json::to_vec(&scopes).map_err(|e| e.to_string())?;
    replace(&sp, &scope_bytes)
        .map_err(|e: io::Error| format!("Can't write secret scopes {}: {e}", sp.display()))
}

/// Lists configured secret names (never their values).
pub fn list(path: &Path) -> Result<Vec<String>, String> {
    Ok(load(path)?.into_keys().collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn set_list_and_load_keep_0600_and_reject_bad_names() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("secrets.env");
        assert!(list(&path).unwrap().is_empty());

        set_scoped(
            &path,
            "ACME_DOCS_TOKEN",
            "s3cret-value\n",
            Some("https://docs.acme.example/openapi.yaml"),
            Some("acme/billing"),
        )
        .unwrap();
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(list(&path).unwrap(), ["ACME_DOCS_TOKEN"]);
        assert_eq!(
            load(&path).unwrap().get("ACME_DOCS_TOKEN").map(String::as_str),
            Some("s3cret-value")
        );
        let scopes = load_scopes(&path);
        assert_eq!(
            scopes.get("ACME_DOCS_TOKEN"),
            Some(&SecretScope {
                host: Some("docs.acme.example".into()),
                repo: Some("acme/billing".into()),
            })
        );

        assert!(set(&path, "bad-name", "x").is_err());
        assert!(set(&path, "ACME_DOCS_TOKEN", "").is_err());
    }

    #[test]
    fn concurrent_sets_preserve_all_keys() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("secrets.env");
        let barrier = std::sync::Barrier::new(4);
        std::thread::scope(|s| {
            for i in 0..4 {
                let b = &barrier;
                let p = &path;
                s.spawn(move || {
                    b.wait();
                    set(p, &format!("KEY_{i}"), &format!("val_{i}")).unwrap();
                });
            }
        });
        let loaded = load(&path).unwrap();
        for i in 0..4 {
            assert_eq!(
                loaded.get(&format!("KEY_{i}")).map(String::as_str),
                Some(format!("val_{i}").as_str())
            );
        }
    }
}
