//! Safe HTTP fetcher for external OpenAPI specs and RSS/Atom feeds, plus `git_spec` reader via GitHub Contents API.

use crate::SPEC;
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use slice_app_kit::github::{self, Auth, Github, Token};
use slice_core::api_bot::{is_blocked_ip, safe_spec_url};
use std::collections::BTreeMap;
use std::time::Duration;
use ureq::unversioned::resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::{DefaultConnector, NextTimeout};

/// Maximum external spec/feed response size: 25 MiB (covers large specs like Stripe's).
pub const MAX_SPEC_BYTES: u64 = 25 << 20;
const FETCH_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_REDIRECTS: usize = 5;

/// DNS resolver that validates every resolved IP against [`is_blocked_ip`] and hands the exact verified socket
/// addresses directly to `ureq`'s connector, eliminating TOCTOU DNS rebinding.
#[derive(Debug, Default)]
struct PublicDnsResolver;

impl Resolver for PublicDnsResolver {
    fn resolve(
        &self,
        uri: &ureq::http::Uri,
        config: &ureq::config::Config,
        timeout: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, ureq::Error> {
        let addrs = DefaultResolver::default().resolve(uri, config, timeout)?;
        if addrs.is_empty() {
            return Err(ureq::Error::HostNotFound);
        }
        if let Some(blocked) = addrs.iter().find(|a| is_blocked_ip(a.ip())) {
            return Err(ureq::Error::Other(Box::new(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                format!("Refusing private/loopback IP {}", blocked.ip()),
            ))));
        }
        Ok(addrs)
    }
}

/// Conditional HTTP metadata cached per URL across polls.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HttpCacheEntry {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub etag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_modified: Option<String>,
}

/// Outcome of a conditional HTTP GET.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FetchOutcome {
    NotModified,
    Fresh {
        body: String,
        cache: HttpCacheEntry,
    },
}

/// Fetches an external URL safely (HTTPS-only unless `allow_loopback`, DNS-validated directly inside the socket
/// resolver against RFC1918/link-local/loopback IPs when `!allow_loopback`, max 25 MiB, max 5 validated redirects,
/// conditional `ETag`/`If-Modified-Since`). Auth tokens are sent only to the initial host and scrubbed from errors.
pub fn fetch_url(
    url: &str,
    cache: Option<&HttpCacheEntry>,
    bearer_token: Option<&str>,
    allow_loopback: bool,
) -> Result<FetchOutcome, String> {
    if !safe_spec_url(url, allow_loopback) {
        return Err(format!("Refusing unsafe URL `{url}` (must be public https://)"));
    }
    let config = github::agent_config(SPEC.program, FETCH_TIMEOUT);
    let agent = if allow_loopback {
        ureq::Agent::new_with_config(config)
    } else {
        ureq::Agent::with_parts(config, DefaultConnector::default(), PublicDnsResolver)
    };
    let initial_host = url_host(url);
    let mut current = url.to_string();

    let scrub = |msg: String| match bearer_token {
        Some(tok) if !tok.is_empty() => msg.replace(tok, "<secret>"),
        _ => msg,
    };

    for hop in 0..=MAX_REDIRECTS {
        let mut req = agent.get(&current);
        if let Some(tok) = bearer_token
            && url_host(&current) == initial_host
        {
            req = req.header("Authorization", &format!("Bearer {tok}"));
        }
        if hop == 0
            && let Some(c) = cache
        {
            if let Some(etag) = &c.etag {
                req = req.header("If-None-Match", etag);
            }
            if let Some(lm) = &c.last_modified {
                req = req.header("If-Modified-Since", lm);
            }
        }
        let mut resp = req
            .call()
            .map_err(|e| scrub(format!("Couldn't fetch {url}: {e}")))?;
        let status = resp.status().as_u16();
        if status == 304 {
            return Ok(FetchOutcome::NotModified);
        }
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            if hop == MAX_REDIRECTS {
                return Err(format!("Too many redirects fetching {url}"));
            }
            let loc = resp
                .headers()
                .get("location")
                .and_then(|v| v.to_str().ok())
                .ok_or_else(|| format!("Redirect without Location header from {url}"))?;
            let next = resolve_redirect(&current, loc)?;
            if !safe_spec_url(&next, allow_loopback) {
                return Err(format!("Refusing unsafe redirect from {url} to `{next}`"));
            }
            current = next;
            continue;
        }
        if !(200..300).contains(&status) {
            return Err(format!("HTTP {status} fetching {url}"));
        }
        let header = |name: &str| {
            resp.headers()
                .get(name)
                .and_then(|v| v.to_str().ok())
                .map(str::to_string)
        };
        let new_cache = HttpCacheEntry {
            etag: header("etag"),
            last_modified: header("last-modified"),
        };
        let body = resp
            .body_mut()
            .with_config()
            .limit(MAX_SPEC_BYTES)
            .read_to_string()
            .map_err(|e| scrub(format!("Couldn't read response from {url}: {e}")))?;
        return Ok(FetchOutcome::Fresh {
            body,
            cache: new_cache,
        });
    }
    Err(format!("Too many redirects fetching {url}"))
}

/// Reads a UTF-8 file from a GitHub repository's Contents API (`/repos/{repo}/contents/{path}`).
/// Returns `Ok(None)` when GitHub answers 404 (file absent).
pub fn fetch_github_file(
    github: &Github,
    token: &Token,
    repo: &str,
    path: &str,
    git_ref: Option<&str>,
) -> Result<Option<(String, bool)>, String> {
    let encoded_path = path.trim_start_matches('/');
    let endpoint = match git_ref {
        Some(r) => format!("/repos/{repo}/contents/{encoded_path}?ref={r}"),
        None => format!("/repos/{repo}/contents/{encoded_path}"),
    };
    let reply = match github.get(Auth::Token(token), &endpoint) {
        Ok(r) => r,
        Err(github::Error::Status { status: 404, .. }) => return Ok(None),
        Err(e) => return Err(format!("Can't read {repo}:{path}: {e}")),
    };
    let Some(encoded) = reply.body["content"].as_str() else {
        return Err(format!("{repo}:{path} is not a readable text file"));
    };
    let cleaned: String = encoded.chars().filter(|c| !c.is_whitespace()).collect();
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(cleaned)
        .map_err(|_| format!("{repo}:{path} has invalid base64 content"))?;
    let text = String::from_utf8(bytes)
        .map_err(|_| format!("{repo}:{path} is not UTF-8"))?;
    Ok(Some((text, reply.fresh)))
}

/// Fetches releases JSON from GitHub (`/repos/{repo}/releases?per_page=20`).
pub fn fetch_github_releases(
    github: &Github,
    token: &Token,
    sdk_repo: &str,
) -> Result<(serde_json::Value, bool), String> {
    let repo = sdk_repo.strip_prefix("github:").unwrap_or(sdk_repo);
    let reply = github
        .get(Auth::Token(token), &format!("/repos/{repo}/releases?per_page=20"))
        .map_err(|e| format!("Can't read releases for {repo}: {e}"))?;
    Ok((reply.body, reply.fresh))
}

fn url_host(url: &str) -> String {
    let after = url.split_once("://").map(|(_, r)| r).unwrap_or(url);
    after
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase()
}

fn resolve_redirect(base: &str, loc: &str) -> Result<String, String> {
    if loc.starts_with("https://") || loc.starts_with("http://") {
        return Ok(loc.to_string());
    }
    if loc.starts_with('/')
        && let Some((scheme, rest)) = base.split_once("://")
    {
        let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
        return Ok(format!("{scheme}://{authority}{loc}"));
    }
    Err(format!("Unsupported redirect target `{loc}`"))
}

/// Builds a map of `source_key -> HttpCacheEntry` from persisted state.
pub type HttpCacheMap = BTreeMap<String, HttpCacheEntry>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_dns_resolver_blocks_loopback_and_private_ips() {
        let cfg = github::agent_config("test", Duration::from_secs(5));
        for target in [
            "https://127.0.0.1/spec.json",
            "https://169.254.169.254/latest/meta-data/",
            "https://10.0.0.1/internal.yaml",
            "https://[::1]/spec.json",
        ] {
            let uri: ureq::http::Uri = target.parse().unwrap();
            let err = PublicDnsResolver
                .resolve(&uri, &cfg, NextTimeout::default())
                .expect_err(target);
            assert!(
                err.to_string().contains("Refusing private/loopback IP"),
                "unexpected error for {target}: {err}"
            );
        }
    }
}
