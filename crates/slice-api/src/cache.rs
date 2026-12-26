//! SHA-keyed lightweight default-branch file cache per installed repository on the server.
//!
//! Refreshed only when a repository's default-branch commit SHA moves, so `slice-api` can run deterministic code
//! search (`slice_core::api_bot::search_files`) and lockfile SDK version lookups 24/7 without cloning repos onto
//! laptops or hitting GitHub Code Search rate limits.

use crate::fetch::fetch_github_file;
use serde::{Deserialize, Serialize};
use slice_app_kit::fs::{create_dir, replace};
use slice_app_kit::github::{Auth, Github, Token};
use slice_core::api_bot::SdkEcosystem;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Maximum number of source/manifest files cached per repository on the server.
const MAX_CACHED_FILES: usize = 300;
/// Maximum size of a single cached file (256 KiB).
const MAX_BLOB_BYTES: u64 = 256 * 1024;

fn default_true() -> bool {
    true
}

/// Cached text files for one repository at a specific default-branch commit SHA.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoTreeCache {
    pub repo: String,
    pub default_branch: String,
    pub head_sha: String,
    /// `(relative_path, utf8_content)`
    pub files: Vec<(String, String)>,
    /// True only when all candidate source files fit within [`MAX_CACHED_FILES`] and every download succeeded.
    /// When false, zero search hits must be classified as `NeedsCheck` rather than `NotUsedHere`.
    #[serde(default = "default_true")]
    pub complete: bool,
}

impl RepoTreeCache {
    /// Extracts installed SDK versions keyed by `(ecosystem, package)` so e.g. `stripe/stripe-go` is never
    /// compared against npm `stripe` or Cargo `async-stripe`.
    pub fn sdk_versions_by_ecosystem(&self) -> BTreeMap<(SdkEcosystem, String), String> {
        let mut out = BTreeMap::new();
        for (path, content) in &self.files {
            let file = path.rsplit('/').next().unwrap_or(path);
            if file == "package.json"
                && let Ok(val) = serde_json::from_str::<serde_json::Value>(content)
            {
                for sec in ["dependencies", "peerDependencies", "optionalDependencies"] {
                    if let Some(map) = val.get(sec).and_then(|v| v.as_object()) {
                        for (k, v) in map {
                            if let Some(s) = v.as_str() {
                                out.insert((SdkEcosystem::Npm, k.clone()), s.to_string());
                            }
                        }
                    }
                }
            } else if file == "Cargo.toml" {
                let mut in_deps = false;
                for line in content.lines() {
                    let t = line.trim();
                    if t.starts_with('[') {
                        in_deps = t == "[dependencies]" || t == "[workspace.dependencies]";
                        continue;
                    }
                    if in_deps && let Some((k, v)) = t.split_once('=') {
                        let v = v.trim();
                        if let Some(rest) = v.strip_prefix('"')
                            && let Some(ver) = rest.split('"').next()
                        {
                            out.insert((SdkEcosystem::Cargo, k.trim().to_string()), ver.to_string());
                        } else if let Some(idx) = v.find("version")
                            && let Some(after) = v[idx + "version".len()..].split_once('"').map(|(_, r)| r)
                            && let Some(ver) = after.split('"').next()
                        {
                            out.insert((SdkEcosystem::Cargo, k.trim().to_string()), ver.to_string());
                        }
                    }
                }
            } else if file == "pyproject.toml" || file == "requirements.txt" {
                for line in content.lines() {
                    let t = line.trim().trim_matches(['"', '\'', ',']);
                    for sep in ["==", ">=", "~="] {
                        if let Some((pkg, ver)) = t.split_once(sep) {
                            let pkg = pkg.trim().split('[').next().unwrap_or("").trim();
                            let ver = ver.trim().split([',', ';', ' ']).next().unwrap_or("").trim();
                            if !pkg.is_empty() && !ver.is_empty() {
                                out.entry((SdkEcosystem::PyPi, pkg.to_string()))
                                    .or_insert_with(|| ver.to_string());
                            }
                            break;
                        }
                    }
                }
            } else if file == "go.mod" {
                for line in content.lines() {
                    let parts: Vec<&str> = line.split_whitespace().collect();
                    if parts.len() >= 2 && parts[0].contains('.') && parts[1].starts_with('v') {
                        // Normalize Go major module suffix (`/v79`) so `github.com/stripe/stripe-go/v79` matches
                        // `github.com/stripe/stripe-go`.
                        let base = strip_go_major_suffix(parts[0]).to_string();
                        out.insert((SdkEcosystem::Go, base), parts[1].to_string());
                    }
                }
            }
        }
        out
    }

    /// Flat `package -> version` view across all ecosystems.
    pub fn sdk_versions(&self) -> BTreeMap<String, String> {
        self.sdk_versions_by_ecosystem()
            .into_iter()
            .map(|((_, pkg), ver)| (pkg, ver))
            .collect()
    }
}

fn strip_go_major_suffix(module: &str) -> &str {
    if let Some((prefix, last)) = module.rsplit_once('/')
        && let Some(digits) = last.strip_prefix('v')
        && !digits.is_empty()
        && digits.chars().all(|c| c.is_ascii_digit())
    {
        return prefix;
    }
    module
}

/// Loads the cached tree for `repo` if its stored `head_sha` matches the live default-branch SHA; otherwise refreshes
/// it from GitHub and saves it to `state_dir/trees/<owner>__<repo>.json`.
pub fn sync_repo_tree(
    state_dir: &Path,
    github: &Github,
    token: &Token,
    repo: &str,
) -> Result<RepoTreeCache, String> {
    let info = github
        .get(Auth::Token(token), &format!("/repos/{repo}"))
        .map_err(|e| format!("Can't read repo metadata for {repo}: {e}"))?;
    let default_branch = info.body["default_branch"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or("main")
        .to_string();

    let commit = github
        .get(
            Auth::Token(token),
            &format!("/repos/{repo}/commits/{default_branch}"),
        )
        .map_err(|e| format!("Can't read head commit of {repo}:{default_branch}: {e}"))?;
    let head_sha = commit.body["sha"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("Missing head sha for {repo}:{default_branch}"))?
        .to_string();

    let path = cache_file(state_dir, repo);
    if let Ok(text) = std::fs::read_to_string(&path)
        && let Ok(existing) = serde_json::from_str::<RepoTreeCache>(&text)
        && existing.head_sha == head_sha
    {
        return Ok(existing);
    }

    let tree_reply = github
        .get(
            Auth::Token(token),
            &format!("/repos/{repo}/git/trees/{head_sha}?recursive=1"),
        )
        .map_err(|e| format!("Can't read git tree for {repo}@{head_sha}: {e}"))?;

    let mut files = Vec::new();
    let mut truncated = tree_reply.body["truncated"].as_bool().unwrap_or(false);
    let mut fetch_failed = false;
    if let Some(entries) = tree_reply.body["tree"].as_array() {
        // Two-pass selection: ALWAYS cache manifests/lockfiles first so large alphabetical trees never hide
        // `package.json` or `pyproject.toml` behind 300 files under `app/` or `crates/`.
        let mut manifests = Vec::new();
        let mut sources = Vec::new();
        for entry in entries {
            if entry["type"].as_str() != Some("blob") {
                continue;
            }
            let size = entry["size"].as_u64().unwrap_or(0);
            if size == 0 || size > MAX_BLOB_BYTES {
                if size > MAX_BLOB_BYTES {
                    truncated = true;
                }
                continue;
            }
            let Some(rel) = entry["path"].as_str() else {
                continue;
            };
            if is_manifest_file(rel) {
                manifests.push(rel);
            } else if worth_caching(rel) {
                sources.push(rel);
            }
        }
        if sources.len() > MAX_CACHED_FILES {
            truncated = true;
        }
        for rel in manifests.into_iter().chain(sources.into_iter().take(MAX_CACHED_FILES)) {
            match fetch_github_file(github, token, repo, rel, Some(&head_sha)) {
                Ok(Some((text, _))) => files.push((rel.to_string(), text)),
                Ok(None) => {}
                Err(_) => fetch_failed = true,
            }
        }
    }

    let complete = !truncated && !fetch_failed;
    let cache = RepoTreeCache {
        repo: repo.to_string(),
        default_branch,
        head_sha,
        files,
        complete,
    };
    // Only persist when every selected blob downloaded cleanly so transient network failures retry on the next pass.
    if !fetch_failed {
        let trees_dir = state_dir.join("trees");
        if create_dir(&trees_dir).is_ok()
            && let Ok(bytes) = serde_json::to_vec(&cache)
        {
            let _ = replace(&path, &bytes);
        }
    }
    Ok(cache)
}

fn cache_file(state_dir: &Path, repo: &str) -> PathBuf {
    let safe = repo.replace('/', "__").to_ascii_lowercase();
    state_dir.join("trees").join(format!("{safe}.json"))
}

fn is_manifest_file(path: &str) -> bool {
    if path
        .split('/')
        .any(|seg| matches!(seg, "node_modules" | "vendor" | "dist" | "build" | "target" | ".git"))
    {
        return false;
    }
    let file = path.rsplit('/').next().unwrap_or(path);
    matches!(
        file,
        "package.json" | "Cargo.toml" | "pyproject.toml" | "requirements.txt" | "go.mod" | ".env.example"
    )
}

fn worth_caching(path: &str) -> bool {
    if is_manifest_file(path) {
        return true;
    }
    if path
        .split('/')
        .any(|seg| matches!(seg, "node_modules" | "vendor" | "dist" | "build" | "target" | ".git"))
    {
        return false;
    }
    matches!(
        path.rsplit('.').next().unwrap_or(""),
        "rs" | "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "py" | "go" | "rb" | "java" | "kt" | "cs" | "php"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sdk_versions_extracts_from_nested_monorepo_manifests() {
        let cache = RepoTreeCache {
            repo: "acme/mono".into(),
            default_branch: "main".into(),
            head_sha: "abc".into(),
            complete: true,
            files: vec![
                (
                    "apps/web/package.json".into(),
                    r#"{"dependencies":{"stripe":"^14.2.0"}}"#.into(),
                ),
                (
                    "crates/billing/Cargo.toml".into(),
                    "[dependencies]\nasync-stripe = \"0.34.0\"\n".into(),
                ),
                (
                    "services/ai/requirements.txt".into(),
                    "openai==1.50.0\n".into(),
                ),
            ],
        };
        let vers = cache.sdk_versions();
        assert_eq!(vers.get("stripe").map(String::as_str), Some("^14.2.0"));
        assert_eq!(vers.get("async-stripe").map(String::as_str), Some("0.34.0"));
        assert_eq!(vers.get("openai").map(String::as_str), Some("1.50.0"));
    }
}
