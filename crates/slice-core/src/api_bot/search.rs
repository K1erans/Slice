//! Deterministic code search, lockfile/manifest auto-discovery, installed SDK version lookup, and call-site
//! verification. Works identically on local checkouts, remote hosts, and `slice-api`'s cached default-branch trees.

use crate::api_bot::change::CallSite;
use crate::api_bot::presets::{PRESETS, SdkEcosystem, presets_for_package};
use crate::rules::glob::glob;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

/// One deterministic grep hit in a repository file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchMatch {
    pub path: String,
    pub line: usize,
    pub text: String,
}

/// One external API suggested by scanning a repository's manifests, lockfiles, and `.env.example`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredApi {
    pub id: String,
    pub name: String,
    pub preset: Option<String>,
    pub reason: String,
    pub detected_pin: Option<String>,
    pub detected_sdk_version: Option<String>,
}

const MAX_FILE_BYTES: usize = 512 * 1024;
const MAX_MATCHES: usize = 100;
const SKIP_DIRS: &[&str] = &[
    ".git",
    "node_modules",
    "target",
    "dist",
    "build",
    "vendor",
    ".venv",
    "venv",
    "__pycache__",
];

/// Searches a directory tree on disk for any of `targets`, honoring optional `scope` globs.
pub fn search_tree(root: &Path, targets: &[String], scope: &[String]) -> Vec<SearchMatch> {
    if targets.is_empty() {
        return Vec::new();
    }
    let files = collect_text_files(root, scope);
    search_files(&files, targets, scope)
}

/// Searches in-memory `(relative_path, content)` pairs for any of `targets`, honoring optional `scope` globs.
pub fn search_files(
    files: &[(String, String)],
    targets: &[String],
    scope: &[String],
) -> Vec<SearchMatch> {
    let needles: Vec<String> = targets
        .iter()
        .map(|t| t.trim())
        .filter(|t| t.len() >= 3)
        .map(|t| t.to_ascii_lowercase())
        .collect();
    if needles.is_empty() {
        return Vec::new();
    }

    let mut matches = Vec::new();
    for (rel, content) in files {
        if !scope.is_empty() && !scope.iter().any(|g| glob(g, rel)) {
            continue;
        }
        if is_lock_or_noise(rel) {
            continue;
        }
        for (idx, line) in content.lines().enumerate() {
            let lower = line.to_ascii_lowercase();
            if needles.iter().any(|n| lower.contains(n)) {
                matches.push(SearchMatch {
                    path: rel.clone(),
                    line: idx + 1,
                    text: line.trim().chars().take(200).collect(),
                });
                if matches.len() >= MAX_MATCHES {
                    return matches;
                }
            }
        }
    }
    matches
}

/// Deterministically scans `root` for known external APIs from package manifests, lockfiles, `.env.example`, and
/// known API base URLs in source files.
pub fn discover_from_tree(root: &Path) -> Vec<DiscoveredApi> {
    let versions = installed_sdk_versions(root);
    let mut found: BTreeMap<String, DiscoveredApi> = BTreeMap::new();

    // 1. Match installed packages against the preset catalog.
    for (pkg, ver) in &versions {
        for preset in presets_for_package(pkg) {
            found
                .entry(preset.slug.to_string())
                .or_insert_with(|| DiscoveredApi {
                    id: preset.slug.to_string(),
                    name: preset.name.to_string(),
                    preset: Some(preset.slug.to_string()),
                    reason: format!("Detected package `{pkg}` ({ver})"),
                    detected_pin: None,
                    detected_sdk_version: Some(ver.clone()),
                });
        }
    }

    // 2. Scan source files & .env.example for known preset base URLs.
    let files = collect_text_files(root, &[]);
    for preset in PRESETS {
        if found.contains_key(preset.slug) {
            continue;
        }
        for (rel, content) in &files {
            if is_lock_or_noise(rel) {
                continue;
            }
            if let Some(host) = preset.base_urls.iter().find(|h| content.contains(*h)) {
                found.insert(
                    preset.slug.to_string(),
                    DiscoveredApi {
                        id: preset.slug.to_string(),
                        name: preset.name.to_string(),
                        preset: Some(preset.slug.to_string()),
                        reason: format!("Detected `{host}` in `{rel}`"),
                        detected_pin: None,
                        detected_sdk_version: None,
                    },
                );
                break;
            }
        }
    }

    found.into_values().collect()
}

/// Extracts `(ecosystem, package_name) -> version` from common manifests & lockfiles at `root`.
pub fn installed_sdk_versions_by_ecosystem(root: &Path) -> BTreeMap<(SdkEcosystem, String), String> {
    let mut out = BTreeMap::new();

    // package.json
    if let Ok(text) = fs::read_to_string(root.join("package.json"))
        && let Ok(val) = serde_json::from_str::<serde_json::Value>(&text)
    {
        for section in ["dependencies", "peerDependencies", "optionalDependencies"] {
            if let Some(map) = val.get(section).and_then(|v| v.as_object()) {
                for (name, ver) in map {
                    if let Some(s) = ver.as_str() {
                        out.insert((SdkEcosystem::Npm, name.clone()), s.to_string());
                    }
                }
            }
        }
    }

    // Cargo.toml (simple line parser for `[dependencies]` section)
    if let Ok(text) = fs::read_to_string(root.join("Cargo.toml")) {
        let mut in_deps = false;
        for line in text.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with('[') {
                in_deps = trimmed == "[dependencies]" || trimmed == "[workspace.dependencies]";
                continue;
            }
            if in_deps && let Some((k, v)) = trimmed.split_once('=') {
                let name = k.trim();
                let val = v.trim();
                if let Some(ver) = extract_quoted_version(val) {
                    out.insert((SdkEcosystem::Cargo, name.to_string()), ver);
                }
            }
        }
    }

    // pyproject.toml / requirements.txt
    for file in ["pyproject.toml", "requirements.txt"] {
        if let Ok(text) = fs::read_to_string(root.join(file)) {
            for line in text.lines() {
                let trimmed = line.trim().trim_matches(['"', '\'', ',']);
                if trimmed.is_empty() || trimmed.starts_with('#') {
                    continue;
                }
                for sep in ["==", ">=", "~=", "<=", "!="] {
                    if let Some((pkg, ver)) = trimmed.split_once(sep) {
                        let pkg = pkg.trim().split('[').next().unwrap_or("").trim();
                        let ver = ver.trim().split([',', ';', ' ']).next().unwrap_or("").trim();
                        if !pkg.is_empty()
                            && pkg.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
                            && !ver.is_empty()
                        {
                            out.entry((SdkEcosystem::PyPi, pkg.to_string()))
                                .or_insert_with(|| ver.to_string());
                        }
                        break;
                    }
                }
            }
        }
    }

    // go.mod
    if let Ok(text) = fs::read_to_string(root.join("go.mod")) {
        for (module, ver) in parse_go_mod(&text) {
            out.insert((SdkEcosystem::Go, module), ver);
        }
    }

    out
}

/// Extracts `package_name -> version` from common manifests & lockfiles at `root`.
pub fn installed_sdk_versions(root: &Path) -> BTreeMap<String, String> {
    installed_sdk_versions_by_ecosystem(root)
        .into_iter()
        .map(|((_, pkg), ver)| (pkg, ver))
        .collect()
}

/// Parses `require` entries from a `go.mod` file, supporting both `require (...)` blocks and single-line
/// `require module vX.Y.Z` directives while ignoring `replace`/`exclude`/`retract` directives and comments.
/// Strips Go major-version path suffixes (`/v2`, `/v79`) so module paths match preset bindings.
pub fn parse_go_mod(content: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut in_require_block = false;
    for raw_line in content.lines() {
        let line = raw_line.split("//").next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if in_require_block {
            if line == ")" {
                in_require_block = false;
                continue;
            }
            push_go_mod_dep(&mut out, line);
            continue;
        }
        if let Some(rest) = line.strip_prefix("require") {
            let after_kw = rest.trim_start();
            if let Some(after_open) = after_kw.strip_prefix('(') {
                if let Some((inside, _)) = after_open.split_once(')') {
                    push_go_mod_dep(&mut out, inside);
                } else {
                    in_require_block = true;
                }
            } else if rest.starts_with(char::is_whitespace) {
                push_go_mod_dep(&mut out, after_kw);
            }
        }
    }
    out
}

fn push_go_mod_dep(out: &mut Vec<(String, String)>, text: &str) {
    let parts: Vec<&str> = text.split_whitespace().collect();
    if parts.len() >= 2 && parts[0].contains('.') && parts[1].starts_with('v') {
        out.push((
            strip_go_major_suffix(parts[0]).to_string(),
            parts[1].to_string(),
        ));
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

/// Verifies that every AI-returned [`CallSite`] actually exists inside `root` (never following symlinks outside
/// `root` and capping file size) and populates its excerpt from the real file lines.
pub fn verify_call_sites(root: &Path, sites: Vec<CallSite>) -> Vec<CallSite> {
    let Ok(canon_root) = fs::canonicalize(root) else {
        return Vec::new();
    };
    let mut verified = Vec::new();
    let mut seen = BTreeSet::new();
    for site in sites {
        if site.path.is_empty()
            || site.path.starts_with('/')
            || site.path.split('/').any(|s| s.is_empty() || s == "." || s == "..")
        {
            continue;
        }
        // Reject any symlink along the path to prevent reading files outside `root`.
        let mut cursor = root.to_path_buf();
        let mut has_symlink = false;
        for seg in site.path.split('/') {
            cursor.push(seg);
            match fs::symlink_metadata(&cursor) {
                Ok(meta) if !meta.file_type().is_symlink() => {}
                _ => {
                    has_symlink = true;
                    break;
                }
            }
        }
        if has_symlink {
            continue;
        }
        let Ok(canon_file) = fs::canonicalize(&cursor) else {
            continue;
        };
        if !canon_file.starts_with(&canon_root) {
            continue;
        }
        let Ok(meta) = fs::metadata(&canon_file) else {
            continue;
        };
        if !meta.is_file() || meta.len() > MAX_FILE_BYTES as u64 {
            continue;
        }
        let Ok(text) = fs::read_to_string(&canon_file) else {
            continue;
        };
        let lines: Vec<&str> = text.lines().collect();
        if lines.is_empty() || site.start_line == 0 || site.start_line > lines.len() {
            continue;
        }
        let end = site.end_line.max(site.start_line).min(lines.len());
        let key = (site.path.clone(), site.start_line, end);
        if !seen.insert(key) {
            continue;
        }
        let excerpt = lines[site.start_line - 1..end]
            .iter()
            .take(8)
            .copied()
            .collect::<Vec<_>>()
            .join("\n");
        verified.push(CallSite {
            path: site.path,
            start_line: site.start_line,
            end_line: end,
            excerpt,
        });
    }
    verified
}

fn extract_quoted_version(val: &str) -> Option<String> {
    if let Some(rest) = val.strip_prefix('"') {
        return rest.split('"').next().map(str::to_string);
    }
    if let Some(at) = val.find("version") {
        let after = &val[at + "version".len()..];
        if let Some(q) = after.find('"') {
            return after[q + 1..].split('"').next().map(str::to_string);
        }
    }
    None
}

fn is_lock_or_noise(rel: &str) -> bool {
    let file = rel.rsplit('/').next().unwrap_or(rel);
    matches!(
        file,
        "package-lock.json"
            | "yarn.lock"
            | "pnpm-lock.yaml"
            | "Cargo.lock"
            | "poetry.lock"
            | "uv.lock"
            | "go.sum"
            | "Gemfile.lock"
    )
}

fn collect_text_files(root: &Path, scope: &[String]) -> Vec<(String, String)> {
    let mut out = Vec::new();
    walk_dir(root, root, scope, &mut out);
    out
}

fn walk_dir(root: &Path, dir: &Path, scope: &[String], out: &mut Vec<(String, String)>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = entries.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() {
            continue;
        }
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if ft.is_dir() {
            if SKIP_DIRS.contains(&name_str.as_ref()) {
                continue;
            }
            walk_dir(root, &entry.path(), scope, out);
        } else if ft.is_file() {
            let path = entry.path();
            let Ok(rel_path) = path.strip_prefix(root) else {
                continue;
            };
            let rel = rel_path.to_string_lossy().replace('\\', "/");
            if !scope.is_empty() && !scope.iter().any(|g| glob(g, &rel)) {
                continue;
            }
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if meta.len() as usize > MAX_FILE_BYTES {
                continue;
            }
            if let Ok(text) = fs::read_to_string(&path) {
                out.push((rel, text));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "slice-api-bot-test-{}-{name}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            TempDir(path)
        }
        fn path(&self) -> &Path {
            &self.0
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn discovers_sdks_and_base_urls_and_searches_within_scope() {
        let dir = TempDir::new("discover");
        fs::write(
            dir.path().join("package.json"),
            r#"{"dependencies": {"stripe": "^17.2.0", "resend": "4.1.0"}}"#,
        )
        .unwrap();
        fs::create_dir_all(dir.path().join("src/billing")).unwrap();
        fs::write(
            dir.path().join("src/billing/tokens.ts"),
            "export async function create() {\n  return fetch('https://api.openai.com/v1/tokens');\n}\n",
        )
        .unwrap();

        let found = discover_from_tree(dir.path());
        let slugs: Vec<&str> = found.iter().map(|d| d.id.as_str()).collect();
        assert!(slugs.contains(&"stripe"), "{slugs:?}");
        assert!(slugs.contains(&"resend"), "{slugs:?}");
        assert!(slugs.contains(&"openai"), "{slugs:?}");

        let hits = search_tree(
            dir.path(),
            &["/v1/tokens".into()],
            &["src/billing/**".into()],
        );
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].path, "src/billing/tokens.ts");
        assert_eq!(hits[0].line, 2);

        let verified = verify_call_sites(
            dir.path(),
            vec![
                CallSite {
                    path: "src/billing/tokens.ts".into(),
                    start_line: 2,
                    end_line: 2,
                    excerpt: String::new(),
                },
                CallSite {
                    path: "src/nonexistent.ts".into(),
                    start_line: 1,
                    end_line: 1,
                    excerpt: String::new(),
                },
            ],
        );
        assert_eq!(verified.len(), 1);
        assert!(verified[0].excerpt.contains("/v1/tokens"));

        // Finding #3: symlink pointing outside repo root must be rejected!
        #[cfg(unix)]
        {
            let outside = TempDir::new("outside");
            let secret = outside.path().join("secret.txt");
            fs::write(&secret, "top-secret-password\n").unwrap();
            let link = dir.path().join("src/leak.txt");
            std::os::unix::fs::symlink(&secret, &link).unwrap();
            let escaped = verify_call_sites(
                dir.path(),
                vec![CallSite {
                    path: "src/leak.txt".into(),
                    start_line: 1,
                    end_line: 1,
                    excerpt: String::new(),
                }],
            );
            assert!(escaped.is_empty(), "symlink escape must be rejected");
        }
    }

    #[test]
    fn parse_go_mod_handles_single_line_and_block_requires() {
        let gomod = "\
module example.com/billing

go 1.23

require github.com/stripe/stripe-go/v79 v79.0.0

require (
    github.com/openai/openai-go v0.1.0 // indirect
)

replace github.com/ignored/mod v1.0.0 => ./local
";
        let deps = parse_go_mod(gomod);
        assert_eq!(
            deps,
            vec![
                ("github.com/stripe/stripe-go".into(), "v79.0.0".into()),
                ("github.com/openai/openai-go".into(), "v0.1.0".into()),
            ]
        );
    }
}
