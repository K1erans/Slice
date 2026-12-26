//! `.github/slice-apis.yml` manifest types, YAML parsing with line-numbered errors, and YAML serialization.

use crate::rules::ParseError;
use crate::rules::yaml::{at, checked_glob, library, options_for_rules};
use serde::{Deserialize, Serialize};
use serde_saphyr::Spanned;
use std::collections::HashSet;

/// Where a shared API Bot manifest lives on the repository's default branch (and on `<org>/.github`).
pub const APIS_PATH: &str = ".github/slice-apis.yml";
/// The only manifest format version this engine reads.
pub const VERSION: u32 = 1;
/// Default polling interval in hours.
pub const DEFAULT_POLL_HOURS: u32 = 6;
/// Minimum allowed polling interval in hours.
pub const MIN_POLL_HOURS: u32 = 1;
/// Maximum allowed polling interval in hours (1 week).
pub const MAX_POLL_HOURS: u32 = 168;

/// A parsed `.github/slice-apis.yml` (or local `apis.yml`) file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiRegistry {
    pub version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub poll_interval_hours: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_issue: Option<bool>,
    pub apis: Vec<ApiEntry>,
}

impl Default for ApiRegistry {
    fn default() -> Self {
        ApiRegistry {
            version: VERSION,
            poll_interval_hours: None,
            auto_issue: None,
            apis: Vec::new(),
        }
    }
}

/// Which change severities surface as actionable alerts for an API.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotifyLevel {
    Breaking,
    #[default]
    BreakingAndDeprecations,
    All,
}

/// One registered API entry in `.github/slice-apis.yml`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiEntry {
    /// Stable slug (`a-z`, `0-9`, `-`, `_`), unique within its file.
    pub id: String,
    /// Optional human-readable display name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Optional built-in preset slug (e.g. `"stripe"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<String>,
    /// Optional pinned API version (e.g. `"2025-03-31.basil"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pin: Option<String>,
    /// Optional repository path globs narrowing code search.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scope: Vec<String>,
    /// Optional severity filter; `None` inherits org default or `BreakingAndDeprecations`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notify: Option<NotifyLevel>,
    /// Optional per-API auto-issue override (`None` inherits registry default).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_issue: Option<bool>,
    /// Repo-level opt-out for an org-inherited API.
    #[serde(default, skip_serializing_if = "is_false")]
    pub disabled: bool,
    /// Org-level repo filter globs (`["billing-*", "!*-archive"]`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub repos: Vec<String>,
    /// Direct sources (OpenAPI URL, `git_spec`, RSS/Atom changelog, GitHub Releases).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<ApiSource>,
    /// Environment variable name holding an auth token on the server (`^[A-Z][A-Z0-9_]*$`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_env: Option<String>,
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// One upstream source for detecting changes to an API.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApiSource {
    /// HTTP(S) URL returning an OpenAPI 3.x or Swagger 2.0 document (JSON or YAML).
    Openapi(String),
    /// OpenAPI/Swagger spec stored in a GitHub repository (cross-repo or same-repo).
    GitSpec(GitSpec),
    /// RSS 2.0 or Atom changelog feed URL.
    ChangelogRss(String),
    /// GitHub Releases for an official SDK or API repo (`github:owner/repo` or `owner/repo`).
    SdkReleases(String),
}

/// A spec file stored inside a GitHub repository.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitSpec {
    /// `owner/repo`. Omit (or set to the current repo) for a same-repo partner spec.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    /// Repository-relative path, e.g. `api/openapi.yaml`.
    pub path: String,
    /// Branch or ref name (defaults to repository default branch when omitted).
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "ref")]
    pub git_ref: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FileIn {
    version: Spanned<u32>,
    #[serde(default)]
    poll_interval_hours: Option<Spanned<u32>>,
    #[serde(default)]
    auto_issue: Option<bool>,
    #[serde(default)]
    apis: Vec<ApiIn>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ApiIn {
    id: Spanned<String>,
    #[serde(default)]
    name: Option<Spanned<String>>,
    #[serde(default)]
    preset: Option<Spanned<String>>,
    #[serde(default)]
    pin: Option<Spanned<String>>,
    #[serde(default)]
    scope: Vec<Spanned<String>>,
    #[serde(default)]
    notify: Option<NotifyLevel>,
    #[serde(default)]
    auto_issue: Option<bool>,
    #[serde(default)]
    disabled: bool,
    #[serde(default)]
    repos: Vec<Spanned<String>>,
    #[serde(default)]
    sources: Vec<Spanned<SourceIn>>,
    #[serde(default)]
    auth_env: Option<Spanned<String>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SourceIn {
    #[serde(default)]
    openapi: Option<Spanned<String>>,
    #[serde(default)]
    git_spec: Option<Spanned<GitSpecIn>>,
    #[serde(default)]
    changelog_rss: Option<Spanned<String>>,
    #[serde(default)]
    sdk_releases: Option<Spanned<String>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GitSpecIn {
    #[serde(default)]
    repo: Option<Spanned<String>>,
    path: Spanned<String>,
    #[serde(default, rename = "ref")]
    git_ref: Option<Spanned<String>>,
}

/// Parses `.github/slice-apis.yml` (or local `apis.yml`), returning a [`ParseError`] naming the exact line on any
/// invalid key, version, URL, secret literal, duplicate ID, or bad glob.
pub fn parse_registry(yaml: &str) -> Result<ApiRegistry, ParseError> {
    let text = yaml.strip_prefix('\u{feff}').unwrap_or(yaml);
    let raw: FileIn = serde_saphyr::from_str_with_options(text, options_for_rules())
        .map_err(|e| library(e, text))?;

    if raw.version.value != VERSION {
        return Err(at(
            &raw.version,
            format!(
                "unsupported version {}; expected {VERSION}",
                raw.version.value
            ),
        ));
    }

    let poll_interval_hours = match raw.poll_interval_hours {
        Some(h) if (MIN_POLL_HOURS..=MAX_POLL_HOURS).contains(&h.value) => Some(h.value),
        Some(h) => {
            return Err(at(
                &h,
                format!(
                    "poll_interval_hours must be between {MIN_POLL_HOURS} and {MAX_POLL_HOURS}, not {}",
                    h.value
                ),
            ));
        }
        None => None,
    };

    let mut seen_ids = HashSet::new();
    let mut apis = Vec::with_capacity(raw.apis.len());
    for api in raw.apis {
        let id = api.id.value.trim().to_string();
        if !valid_api_id(&id) {
            return Err(at(
                &api.id,
                format!(
                    "invalid api id `{id}` (use 1 to 64 lowercase letters, digits, `-` or `_`, starting with a letter or digit)"
                ),
            ));
        }
        if !seen_ids.insert(id.clone()) {
            return Err(at(&api.id, format!("duplicate api id `{id}`")));
        }

        let name = match api.name {
            Some(n) => {
                let s = n.value.trim().to_string();
                if s.is_empty() {
                    return Err(at(&n, "name can't be empty".into()));
                }
                Some(s)
            }
            None => None,
        };

        let preset = match api.preset {
            Some(p) => {
                let slug = p.value.trim().to_ascii_lowercase();
                if crate::api_bot::presets::find_preset(&slug).is_none() {
                    return Err(at(&p, format!("unknown preset `{slug}`")));
                }
                Some(slug)
            }
            None => None,
        };

        let pin = match api.pin {
            Some(p) => {
                let s = p.value.trim().to_string();
                if s.is_empty() {
                    return Err(at(&p, "pin can't be empty".into()));
                }
                Some(s)
            }
            None => None,
        };

        let mut scope = Vec::with_capacity(api.scope.len());
        for g in api.scope {
            scope.push(checked_glob(g, "use scope globs without a leading `!`")?);
        }

        let mut repos = Vec::with_capacity(api.repos.len());
        for r in api.repos {
            let trimmed = r.value.trim();
            if trimmed.is_empty() || trimmed == "!" {
                return Err(at(&r, "repo pattern can't be empty".into()));
            }
            repos.push(trimmed.to_string());
        }

        let mut sources = Vec::with_capacity(api.sources.len());
        for src in api.sources {
            sources.push(parse_source(src)?);
        }

        let auth_env = match api.auth_env {
            Some(a) => {
                let env_name = a.value.trim();
                if !valid_auth_env(env_name) {
                    return Err(at(
                        &a,
                        "auth_env must be an environment variable name (like ACME_DOCS_TOKEN), never a literal token or secret".into(),
                    ));
                }
                Some(env_name.to_string())
            }
            None => None,
        };

        apis.push(ApiEntry {
            id,
            name,
            preset,
            pin,
            scope,
            notify: api.notify,
            auto_issue: api.auto_issue,
            disabled: api.disabled,
            repos,
            sources,
            auth_env,
        });
    }

    Ok(ApiRegistry {
        version: VERSION,
        poll_interval_hours,
        auto_issue: raw.auto_issue,
        apis,
    })
}

fn parse_source(src: Spanned<SourceIn>) -> Result<ApiSource, ParseError> {
    let count = usize::from(src.value.openapi.is_some())
        + usize::from(src.value.git_spec.is_some())
        + usize::from(src.value.changelog_rss.is_some())
        + usize::from(src.value.sdk_releases.is_some());
    if count != 1 {
        return Err(at(
            &src,
            "each source must specify exactly one of openapi, git_spec, changelog_rss, or sdk_releases".into(),
        ));
    }
    if let Some(u) = src.value.openapi {
        let url = u.value.trim().to_string();
        if !safe_spec_url(&url, true) {
            return Err(at(
                &u,
                format!("openapi URL must start with https:// (plain http:// only for localhost/127.0.0.1/[::1]), not `{url}`"),
            ));
        }
        return Ok(ApiSource::Openapi(url));
    }
    if let Some(u) = src.value.changelog_rss {
        let url = u.value.trim().to_string();
        if !safe_spec_url(&url, true) {
            return Err(at(
                &u,
                format!("changelog_rss URL must start with https:// (plain http:// only for localhost/127.0.0.1/[::1]), not `{url}`"),
            ));
        }
        return Ok(ApiSource::ChangelogRss(url));
    }
    if let Some(s) = src.value.sdk_releases {
        let raw = s.value.trim();
        let repo = raw.strip_prefix("github:").unwrap_or(raw);
        crate::merge_app::RepoName::parse(repo)
            .map_err(|_| at(&s, format!("sdk_releases must name a GitHub repository (`github:owner/repo` or `owner/repo`), not `{raw}`")))?;
        return Ok(ApiSource::SdkReleases(format!("github:{repo}")));
    }
    if let Some(gs) = src.value.git_spec {
        let repo = match gs.value.repo {
            Some(r) => {
                let trimmed = r.value.trim();
                crate::merge_app::RepoName::parse(trimmed)
                    .map_err(|_| at(&r, format!("git_spec.repo must be `owner/name`, not `{trimmed}`")))?;
                Some(trimmed.to_string())
            }
            None => None,
        };
        let path = gs.value.path.value.trim().to_string();
        if path.is_empty()
            || path.starts_with('/')
            || path.split('/').any(|seg| seg.is_empty() || seg == "." || seg == "..")
        {
            return Err(at(
                &gs.value.path,
                format!("git_spec.path must be a clean relative repository path, not `{path}`"),
            ));
        }
        let git_ref = match gs.value.git_ref {
            Some(r) => {
                let trimmed = r.value.trim().to_string();
                if trimmed.is_empty() || trimmed.contains(char::is_whitespace) || trimmed.contains("..") {
                    return Err(at(&r, format!("invalid git_spec.ref `{trimmed}`")));
                }
                Some(trimmed)
            }
            None => None,
        };
        return Ok(ApiSource::GitSpec(GitSpec {
            repo,
            path,
            git_ref,
        }));
    }
    unreachable!("count == 1 checked above")
}

/// Valid API slug: 1..=64 of `a-z`, `0-9`, `-`, `_`, starting with `a-z` or `0-9`.
pub fn valid_api_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 64
        && (bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit())
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-' || *b == b'_')
}

/// Valid `auth_env` variable name: `^[A-Z][A-Z0-9_]{1,127}$`, rejecting bearer tokens, secrets, and whitespace.
pub fn valid_auth_env(name: &str) -> bool {
    let bytes = name.as_bytes();
    bytes.len() >= 2
        && bytes.len() <= 128
        && bytes[0].is_ascii_uppercase()
        && bytes
            .iter()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || *b == b'_')
}

/// Whether `ip` is a loopback, private (RFC1918 / ULA), link-local (`169.254.0.0/16`, `fe80::/10`),
/// unspecified, broadcast, documentation, or multicast address that external spec fetchers must never contact.
pub fn is_blocked_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => {
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_broadcast()
                || v4.is_unspecified()
                || v4.is_multicast()
                || v4.is_documentation()
                // Carrier-grade NAT 100.64.0.0/10
                || (v4.octets()[0] == 100 && (v4.octets()[1] & 0xc0) == 64)
        }
        std::net::IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_blocked_ip(std::net::IpAddr::V4(mapped));
            }
            let seg0 = v6.segments()[0];
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                // Unique local fc00::/7
                || (seg0 & 0xfe00) == 0xfc00
                // Link-local fe80::/10
                || (seg0 & 0xffc0) == 0xfe80
        }
    }
}

/// Validates an external spec/feed URL:
/// - Rejects any whitespace, control characters (`\r`, `\n`, `\0`, …), or credentials (`user@host`).
/// - Requires `https://` with a public host (rejecting private/link-local/loopback IP literals and `.local`/metadata
///   hostnames), except loopback (`localhost`, `127.0.0.1`, `[::1]`) when `allow_loopback` is explicitly true.
pub fn safe_spec_url(url: &str, allow_loopback: bool) -> bool {
    if url.is_empty()
        || url.len() > 4096
        || url.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return false;
    }
    let scheme = |s: &str| {
        url.get(..s.len())
            .is_some_and(|p| p.eq_ignore_ascii_case(s))
    };
    let (is_http, rest) = if scheme("https://") {
        (false, &url["https://".len()..])
    } else if allow_loopback && scheme("http://") {
        (true, &url["http://".len()..])
    } else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.is_empty() || authority.contains('@') {
        return false;
    }
    let host = match authority.strip_prefix('[') {
        Some(r) => match r.split_once(']') {
            Some((ip, port)) if port.is_empty() || port.starts_with(':') => ip,
            _ => return false,
        },
        None => authority.split(':').next().unwrap_or_default(),
    };
    if host.is_empty() {
        return false;
    }
    let host_lower = host.trim_end_matches('.').to_ascii_lowercase();
    let is_loopback_name = host_lower == "localhost"
        || host_lower == "127.0.0.1"
        || host_lower == "::1"
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback());
    if is_http {
        return allow_loopback && is_loopback_name;
    }
    if is_loopback_name {
        return allow_loopback;
    }
    if host_lower.ends_with(".localhost")
        || host_lower.ends_with(".local")
        || host_lower == "metadata.google.internal"
    {
        return false;
    }
    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        return !is_blocked_ip(ip);
    }
    true
}

/// Serializes an [`ApiRegistry`] back into clean, human-readable `.github/slice-apis.yml` YAML.
pub fn to_yaml(registry: &ApiRegistry) -> String {
    let mut out = String::new();
    out.push_str(&format!("version: {}\n", registry.version));
    if let Some(hours) = registry.poll_interval_hours {
        out.push_str(&format!("poll_interval_hours: {hours}\n"));
    }
    if let Some(auto_issue) = registry.auto_issue {
        out.push_str(&format!("auto_issue: {auto_issue}\n"));
    }
    if registry.apis.is_empty() {
        out.push_str("apis: []\n");
        return out;
    }
    out.push_str("\napis:\n");
    for (i, api) in registry.apis.iter().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        out.push_str(&format!("  - id: {}\n", api.id));
        if let Some(name) = &api.name {
            out.push_str(&format!("    name: {}\n", yaml_str(name)));
        }
        if let Some(preset) = &api.preset {
            out.push_str(&format!("    preset: {preset}\n"));
        }
        if let Some(pin) = &api.pin {
            out.push_str(&format!("    pin: {}\n", yaml_str(pin)));
        }
        if !api.scope.is_empty() {
            out.push_str(&format!("    scope: {}\n", yaml_list(&api.scope)));
        }
        if let Some(notify) = api.notify {
            let label = match notify {
                NotifyLevel::Breaking => "breaking",
                NotifyLevel::BreakingAndDeprecations => "breaking_and_deprecations",
                NotifyLevel::All => "all",
            };
            out.push_str(&format!("    notify: {label}\n"));
        }
        if let Some(auto_issue) = api.auto_issue {
            out.push_str(&format!("    auto_issue: {auto_issue}\n"));
        }
        if api.disabled {
            out.push_str("    disabled: true\n");
        }
        if !api.repos.is_empty() {
            out.push_str(&format!("    repos: {}\n", yaml_list(&api.repos)));
        }
        if !api.sources.is_empty() {
            out.push_str("    sources:\n");
            for src in &api.sources {
                match src {
                    ApiSource::Openapi(url) => {
                        out.push_str(&format!("      - openapi: {url}\n"));
                    }
                    ApiSource::ChangelogRss(url) => {
                        out.push_str(&format!("      - changelog_rss: {url}\n"));
                    }
                    ApiSource::SdkReleases(repo) => {
                        out.push_str(&format!("      - sdk_releases: {repo}\n"));
                    }
                    ApiSource::GitSpec(gs) => {
                        out.push_str("      - git_spec:\n");
                        if let Some(repo) = &gs.repo {
                            out.push_str(&format!("          repo: {repo}\n"));
                        }
                        out.push_str(&format!("          path: {}\n", yaml_str(&gs.path)));
                        if let Some(r) = &gs.git_ref {
                            out.push_str(&format!("          ref: {}\n", yaml_str(r)));
                        }
                    }
                }
            }
        }
        if let Some(auth_env) = &api.auth_env {
            out.push_str(&format!("    auth_env: {auth_env}\n"));
        }
    }
    out
}

fn yaml_str(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| format!("\"{s}\""))
}

fn yaml_list(items: &[String]) -> String {
    let quoted: Vec<String> = items.iter().map(|s| yaml_str(s)).collect();
    format!("[{}]", quoted.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_spec_url_rejects_newlines_control_chars_and_ssrf_targets() {
        // Finding #1: newline injection on loopback must be rejected!
        assert!(!safe_spec_url(
            "http://127.0.0.1:1/a\nurl = file:///etc/hostname\n#",
            true
        ));
        assert!(!safe_spec_url("https://api.example.com/spec\r\nX: 1", false));
        // Finding #2: private/link-local/metadata IPs and loopback when disabled
        assert!(!safe_spec_url("https://169.254.169.254/latest/meta-data/", true));
        assert!(!safe_spec_url("https://10.0.0.1/spec.json", true));
        assert!(!safe_spec_url("https://192.168.1.5/spec.json", true));
        assert!(!safe_spec_url("https://[fe80::1]/spec.json", true));
        assert!(!safe_spec_url("https://[::ffff:127.0.0.1]/spec.json", false));
        assert!(!safe_spec_url("http://127.0.0.1:8080/admin", false));
        assert!(!safe_spec_url("https://127.0.0.1:8080/admin", false));
        assert!(!safe_spec_url("https://metadata.google.internal/", true));
        assert!(safe_spec_url("http://127.0.0.1:8080/spec.json", true));
        assert!(safe_spec_url("https://api.stripe.com/spec.json", false));
    }

    #[test]
    fn example_manifest_round_trips() {
        let yaml = r#"
version: 1
poll_interval_hours: 12
auto_issue: true
apis:
  - id: stripe
    preset: stripe
    pin: "2025-03-31.basil"
    scope: ["src/billing/**"]
    notify: breaking_and_deprecations

  - id: acme-partner
    name: Acme Payments
    sources:
      - openapi: https://docs.acme.test/openapi.yaml
      - changelog_rss: https://docs.acme.test/changelog.xml
      - sdk_releases: github:acme/acme-node
    auth_env: ACME_DOCS_TOKEN

  - id: internal-ledger
    name: Ledger Service
    sources:
      - git_spec:
          repo: acme/ledger-service
          path: api/openapi.yaml
          ref: main
"#;
        let parsed = parse_registry(yaml).expect("valid manifest");
        assert_eq!(parsed.poll_interval_hours, Some(12));
        assert_eq!(parsed.apis.len(), 3);
        let serialized = to_yaml(&parsed);
        let reparsed = parse_registry(&serialized).expect("round-trip");
        assert_eq!(parsed, reparsed);
    }

    #[test]
    fn rejects_literal_secrets_in_auth_env_with_line_number() {
        let yaml = "version: 1\napis:\n  - id: partner\n    auth_env: \"Bearer sk_live_12345\"\n";
        let err = parse_registry(yaml).unwrap_err();
        assert_eq!(err.line, 4);
        assert!(err.message.contains("auth_env"), "{err}");
    }

    #[test]
    fn rejects_unknown_keys_duplicate_ids_bad_urls_and_bad_intervals() {
        let err = parse_registry("version: 2\napis: []\n").unwrap_err();
        assert_eq!(err.line, 1);

        let err = parse_registry("version: 1\nunknown_key: true\n").unwrap_err();
        assert_eq!(err.line, 2);

        let err = parse_registry("version: 1\npoll_interval_hours: 0\n").unwrap_err();
        assert_eq!(err.line, 2);

        let err = parse_registry("version: 1\napis:\n  - id: stripe\n  - id: stripe\n").unwrap_err();
        assert_eq!(err.line, 4);
        assert!(err.message.contains("duplicate"), "{err}");

        let err = parse_registry(
            "version: 1\napis:\n  - id: bad\n    sources:\n      - openapi: http://example.com/spec.yaml\n",
        )
        .unwrap_err();
        assert_eq!(err.line, 5);
        assert!(err.message.contains("https://"), "{err}");

        // Same-repo git_spec (omitting repo) is allowed.
        let same = parse_registry(
            "version: 1\napis:\n  - id: bank\n    sources:\n      - git_spec:\n          path: vendor/bank.yaml\n",
        )
        .unwrap();
        assert_eq!(
            same.apis[0].sources[0],
            ApiSource::GitSpec(GitSpec {
                repo: None,
                path: "vendor/bank.yaml".into(),
                git_ref: None,
            })
        );
    }
}
