//! Safe desktop fallback HTTP fetcher via system `curl` (matching `src/jev.rs` so `slice` stays zero-HTTP-dep).
//!
//! - Public HTTPS-only in production (`allow_loopback` enabled only under `cfg(test)`).
//! - Resolves DNS and validates every IP against [`is_blocked_ip`] BEFORE connecting, and pins the verified IP
//!   with curl `resolve = "host:port:ip"` to prevent DNS rebinding and private-network SSRF.
//! - Follows redirects manually in Rust (max 5 hops, validating every redirect target and DNS IP; never passing
//!   `Authorization` to a different host).
//! - Rejects `\r`, `\n`, `\0` in URLs, bearer tokens, ETags, and Last-Modified headers so curl `--config -`
//!   directives can never be injected.
//! - Caps streamed stdout reading to 25 MiB + header slack and handles proxy `200 Connection established` preambles.

use crate::api_bot::store::DesktopHttpCache;
use slice_core::api_bot::{is_blocked_ip, safe_spec_url};
use std::io::{Read, Write};
use std::net::{IpAddr, ToSocketAddrs};
use std::process::{Command, Stdio};

const MAX_BYTES: usize = 25 << 20;
const HEADER_SLACK: usize = 65_536;
const MAX_REDIRECTS: usize = 5;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FetchResult {
    NotModified,
    Fresh {
        body: String,
        cache: DesktopHttpCache,
    },
}

/// Fetches `url` using system `curl` with conditional ETag/Last-Modified support.
pub fn fetch_url(
    url: &str,
    cache: Option<&DesktopHttpCache>,
    bearer_token: Option<&str>,
) -> Result<FetchResult, String> {
    fetch_url_with(url, cache, bearer_token, cfg!(test))
}

fn fetch_url_with(
    url: &str,
    cache: Option<&DesktopHttpCache>,
    bearer_token: Option<&str>,
    allow_loopback: bool,
) -> Result<FetchResult, String> {
    if !safe_spec_url(url, allow_loopback) {
        return Err(format!(
            "Refusing unsafe URL `{url}` (must be public https:// without whitespace or control chars)."
        ));
    }
    if let Some(tok) = bearer_token
        && !tok.is_empty()
        && has_control_or_newline(tok)
    {
        return Err("Refusing auth token containing control characters or newlines.".into());
    }
    let scrub = |s: String| match bearer_token {
        Some(tok) if !tok.is_empty() => s.replace(tok, "<secret>"),
        _ => s,
    };

    let initial_host = url_authority(url);
    let mut current = url.to_string();

    for hop in 0..=MAX_REDIRECTS {
        let pinned = if allow_loopback {
            None
        } else {
            Some(resolve_and_verify_public_ip(&current)?)
        };

        let mut cfg = String::new();
        cfg.push_str(&format!("url = \"{}\"\n", escape(&current)));
        if allow_loopback {
            cfg.push_str("proto = \"=http,https\"\n");
        } else {
            cfg.push_str("proto = \"=https\"\n");
        }
        if let Some((host, port, ip)) = &pinned {
            let ip_str = match ip {
                IpAddr::V4(v4) => v4.to_string(),
                IpAddr::V6(v6) => format!("[{v6}]"),
            };
            cfg.push_str(&format!(
                "resolve = \"{}:{}:{}\"\n",
                escape(host),
                port,
                ip_str
            ));
        }
        cfg.push_str("max-time = 30\n");
        cfg.push_str(&format!("max-filesize = {MAX_BYTES}\n"));
        cfg.push_str("silent\n");
        cfg.push_str("show-error\n");
        cfg.push_str("include\n");
        cfg.push_str("user-agent = \"slice-api-bot\"\n");
        if let Some(tok) = bearer_token
            && !tok.is_empty()
            && url_authority(&current) == initial_host
        {
            cfg.push_str(&format!(
                "header = \"Authorization: Bearer {}\"\n",
                escape(tok)
            ));
        }
        if hop == 0
            && let Some(c) = cache
        {
            if let Some(etag) = &c.etag
                && !has_control_or_newline(etag)
            {
                cfg.push_str(&format!("header = \"If-None-Match: {}\"\n", escape(etag)));
            }
            if let Some(lm) = &c.last_modified
                && !has_control_or_newline(lm)
            {
                cfg.push_str(&format!(
                    "header = \"If-Modified-Since: {}\"\n",
                    escape(lm)
                ));
            }
        }

        let mut child = Command::new("curl")
            .args(["-q", "--config", "-"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|_| "Slice needs `curl` installed to poll APIs from desktop.".to_string())?;

        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(cfg.as_bytes());
        }

        let limit = MAX_BYTES + HEADER_SLACK;
        let mut stdout_buf = Vec::new();
        let mut exceeded = false;
        if let Some(stdout) = child.stdout.take() {
            let mut reader = stdout.take((limit + 1) as u64);
            let _ = reader.read_to_end(&mut stdout_buf);
            if stdout_buf.len() > limit {
                exceeded = true;
                let _ = child.kill();
            }
        }
        let mut stderr_buf = Vec::new();
        if let Some(stderr) = child.stderr.take() {
            let _ = stderr.take(16_384).read_to_end(&mut stderr_buf);
        }
        let status = child
            .wait()
            .map_err(|e| scrub(format!("Failed running curl for {url}: {e}")))?;

        if exceeded {
            return Err(format!("Response from {url} exceeded the 25 MiB limit."));
        }
        if !status.success() {
            let err = String::from_utf8_lossy(&stderr_buf).trim().to_string();
            return Err(scrub(format!("Couldn't fetch {url}: {err}")));
        }
        let raw = String::from_utf8_lossy(&stdout_buf);
        let (headers, body) = split_final_http_response(&raw)?;
        let code = parse_status_code(headers).unwrap_or(0);
        if code == 304 {
            return Ok(FetchResult::NotModified);
        }
        if matches!(code, 301 | 302 | 303 | 307 | 308) {
            if hop == MAX_REDIRECTS {
                return Err(format!("Too many redirects fetching {url}"));
            }
            let loc = find_header(headers, "location")
                .ok_or_else(|| format!("Redirect without Location header from {url}"))?;
            let next = resolve_redirect(&current, loc)?;
            if !safe_spec_url(&next, allow_loopback) {
                return Err(format!("Refusing unsafe redirect from {url} to `{next}`"));
            }
            current = next;
            continue;
        }
        if !(200..300).contains(&code) {
            return Err(format!("HTTP {code} fetching {url}"));
        }
        let mut new_cache = DesktopHttpCache::default();
        for line in headers.lines().skip(1) {
            if let Some((k, v)) = line.split_once(':') {
                let val = v.trim();
                if has_control_or_newline(val) {
                    continue;
                }
                if k.eq_ignore_ascii_case("etag") {
                    new_cache.etag = Some(val.to_string());
                } else if k.eq_ignore_ascii_case("last-modified") {
                    new_cache.last_modified = Some(val.to_string());
                }
            }
        }
        return Ok(FetchResult::Fresh {
            body: body.to_string(),
            cache: new_cache,
        });
    }
    Err(format!("Too many redirects fetching {url}"))
}

fn resolve_and_verify_public_ip(url: &str) -> Result<(String, u16, IpAddr), String> {
    let authority = url_authority(url);
    let default_port: u16 = if url.starts_with("http://") { 80 } else { 443 };
    let (host, port) = split_host_port(&authority, default_port)?;
    let addrs = (host.as_str(), port)
        .to_socket_addrs()
        .map_err(|e| format!("DNS resolution failed for {url}: {e}"))?;
    let mut chosen = None;
    for addr in addrs {
        if is_blocked_ip(addr.ip()) {
            return Err(format!(
                "Refusing private/loopback IP {} resolved for {url}",
                addr.ip()
            ));
        }
        if chosen.is_none() {
            chosen = Some(addr.ip());
        }
    }
    let ip = chosen.ok_or_else(|| format!("No IP addresses resolved for {url}"))?;
    Ok((host, port, ip))
}

fn split_host_port(authority: &str, default_port: u16) -> Result<(String, u16), String> {
    if let Some(rest) = authority.strip_prefix('[') {
        let (ip, after) = rest
            .split_once(']')
            .ok_or_else(|| format!("Malformed IPv6 authority `{authority}`"))?;
        let port = match after.strip_prefix(':') {
            Some(p) => p
                .parse::<u16>()
                .map_err(|_| format!("Invalid port in `{authority}`"))?,
            None => default_port,
        };
        return Ok((ip.to_string(), port));
    }
    if let Some((h, p)) = authority.rsplit_once(':')
        && let Ok(port) = p.parse::<u16>()
    {
        return Ok((h.to_string(), port));
    }
    Ok((authority.to_string(), default_port))
}

fn url_authority(url: &str) -> String {
    url.split_once("://")
        .map(|(_, r)| r)
        .unwrap_or(url)
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase()
}

fn resolve_redirect(base: &str, loc: &str) -> Result<String, String> {
    let loc = loc.trim();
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

fn find_header<'a>(headers: &'a str, name: &str) -> Option<&'a str> {
    headers.lines().skip(1).find_map(|line| {
        let (k, v) = line.split_once(':')?;
        k.eq_ignore_ascii_case(name).then(|| v.trim())
    })
}

fn has_control_or_newline(s: &str) -> bool {
    s.chars().any(|c| c.is_control() || c == '\r' || c == '\n')
}

fn escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

fn split_final_http_response(raw: &str) -> Result<(&str, &str), String> {
    let mut rest = raw;
    loop {
        let sep = rest
            .find("\r\n\r\n")
            .map(|i| (i, 4))
            .or_else(|| rest.find("\n\n").map(|i| (i, 2)));
        let Some((idx, len)) = sep else {
            return Err("Unreadable HTTP response.".into());
        };
        let headers = &rest[..idx];
        let after = &rest[idx + len..];
        let status_line = headers.lines().next().unwrap_or_default();
        let status = parse_status_code(headers).unwrap_or(0);
        let is_proxy_connect = status == 200
            && status_line
                .to_ascii_lowercase()
                .contains("connection established");
        if (status == 100 || is_proxy_connect) && after.starts_with("HTTP/") {
            rest = after;
            continue;
        }
        return Ok((headers, after));
    }
}

fn parse_status_code(headers: &str) -> Option<u16> {
    headers
        .lines()
        .next()?
        .split_whitespace()
        .nth(1)?
        .parse()
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::net::TcpListener;

    #[test]
    fn refuses_plain_http_ssrf_and_curl_config_newline_injection() {
        assert!(fetch_url("http://example.com/spec.json", None, None).is_err());
        assert!(
            fetch_url(
                "http://127.0.0.1:1/a\nurl = file:///etc/hostname\n#",
                None,
                None
            )
            .is_err()
        );
        assert!(
            fetch_url(
                "http://127.0.0.1:1/spec.json",
                None,
                Some("tok\noutput = /tmp/pwn")
            )
            .is_err()
        );
        assert!(fetch_url_with("http://127.0.0.1:8080/admin", None, None, false).is_err());
        assert!(
            fetch_url_with("https://169.254.169.254/latest/meta-data/", None, None, false).is_err()
        );
        // Proxy CONNECT preamble must be skipped cleanly before the real HTTP response
        let raw = "HTTP/1.1 200 Connection established\r\n\r\nHTTP/1.1 200 OK\r\nETag: \"x\"\r\n\r\n{\"ok\":true}";
        let (h, b) = split_final_http_response(raw).unwrap();
        assert_eq!(parse_status_code(h), Some(200));
        assert_eq!(b, "{\"ok\":true}");
    }

    #[test]
    fn fetches_loopback_with_bearer_and_etag() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            for (i, stream) in listener.incoming().flatten().take(2).enumerate() {
                let mut s = stream;
                let mut buf = [0u8; 4096];
                let n = s.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                assert!(req.contains("Authorization: Bearer secret-tok"));
                if i == 0 {
                    let body = r#"{"ok":true}"#;
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nETag: \"v1\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = s.write_all(resp.as_bytes());
                } else {
                    assert!(req.contains("If-None-Match: \"v1\""));
                    let resp = "HTTP/1.1 304 Not Modified\r\nConnection: close\r\n\r\n";
                    let _ = s.write_all(resp.as_bytes());
                }
            }
        });

        let url = format!("http://{addr}/spec.json");
        let FetchResult::Fresh { body, cache } =
            fetch_url(&url, None, Some("secret-tok")).unwrap()
        else {
            panic!("expected fresh");
        };
        assert_eq!(body, r#"{"ok":true}"#);
        assert_eq!(cache.etag.as_deref(), Some("\"v1\""));

        let res2 = fetch_url(&url, Some(&cache), Some("secret-tok")).unwrap();
        assert_eq!(res2, FetchResult::NotModified);
    }
}
