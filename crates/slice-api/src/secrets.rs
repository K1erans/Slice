//! Private `secrets.env` storage (mode `0600`) for `auth_env` tokens on the server.
//!
//! Secret values never appear in logs, error messages, or command-line arguments: `slice-api secret set <NAME>`
//! reads the token from stdin and atomically rewrites `secrets.env` with mode `0600`.

use slice_app_kit::fs::{create_dir, read_private, replace};
use slice_core::api_bot::valid_auth_env;
use std::collections::BTreeMap;
use std::io;
use std::path::Path;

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

/// Sets `name` to `value` in `path` (mode `0600`). Refuses invalid env names or empty/multiline values.
pub fn set(path: &Path, name: &str, value: &str) -> Result<(), String> {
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
    replace(path, text.as_bytes()).map_err(|e: io::Error| {
        format!("Can't write secrets file {}: {e}", path.display())
    })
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

        set(&path, "ACME_DOCS_TOKEN", "s3cret-value\n").unwrap();
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(list(&path).unwrap(), ["ACME_DOCS_TOKEN"]);
        assert_eq!(
            load(&path).unwrap().get("ACME_DOCS_TOKEN").map(String::as_str),
            Some("s3cret-value")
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
