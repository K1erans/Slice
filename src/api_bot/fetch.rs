//! Safe desktop fallback HTTP fetcher via system `curl` (matching `src/jev.rs` so `slice` stays zero-HTTP-dep).
//!
//! - HTTPS-only (loopback `http://127.0.0.1` / `localhost` permitted for tests).
//! - Any auth token (`auth_env`) travels ONLY on `curl --config -` stdin, never in argv or logs.
//! - Hard limits: 30s timeout, max 5 redirects, max 25 MiB response, `-q` (ignores `~/.curlrc`).

use crate::api_bot::store::DesktopHttpCache;
use slice_core::api_bot::safe_spec_url;
use std::io::Write;
use std::process::{Command, Stdio};

const MAX_BYTES: usize = 25 << 20;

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
    if !safe_spec_url(url, true) {
        return Err(format!("Refusing unsafe URL `{url}` (must be https://)."));
    }
    let scrub = |s: String| match bearer_token {
        Some(tok) if !tok.is_empty() => s.replace(tok, "<secret>"),
        _ => s,
    };

    let mut cfg = String::new();
    cfg.push_str(&format!("url = \"{}\"\n", escape(url)));
    cfg.push_str("max-time = 30\n");
    cfg.push_str("max-redirs = 5\n");
    cfg.push_str(&format!("max-filesize = {MAX_BYTES}\n"));
    cfg.push_str("location\n");
    cfg.push_str("silent\n");
    cfg.push_str("show-error\n");
    cfg.push_str("include\n");
    cfg.push_str("user-agent = \"slice-api-bot\"\n");
    if let Some(tok) = bearer_token
        && !tok.is_empty()
    {
        cfg.push_str(&format!("header = \"Authorization: Bearer {}\"\n", escape(tok)));
    }
    if let Some(c) = cache {
        if let Some(etag) = &c.etag {
            cfg.push_str(&format!("header = \"If-None-Match: {}\"\n", escape(etag)));
        }
        if let Some(lm) = &c.last_modified {
            cfg.push_str(&format!("header = \"If-Modified-Since: {}\"\n", escape(lm)));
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
    let out = child
        .wait_with_output()
        .map_err(|e| scrub(format!("Failed running curl for {url}: {e}")))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(scrub(format!("Couldn't fetch {url}: {err}")));
    }
    if out.stdout.len() > MAX_BYTES + 65536 {
        return Err(format!("Response from {url} exceeded the 25 MiB limit."));
    }
    let raw = String::from_utf8_lossy(&out.stdout);
    // Split final HTTP headers from body (redirects may produce multiple HTTP/ header blocks).
    let (headers, body) = split_final_http_response(&raw)?;
    let status = parse_status_code(headers).unwrap_or(0);
    if status == 304 {
        return Ok(FetchResult::NotModified);
    }
    if !(200..300).contains(&status) {
        return Err(format!("HTTP {status} fetching {url}"));
    }
    let mut new_cache = DesktopHttpCache::default();
    for line in headers.lines().skip(1) {
        if let Some((k, v)) = line.split_once(':') {
            if k.eq_ignore_ascii_case("etag") {
                new_cache.etag = Some(v.trim().to_string());
            } else if k.eq_ignore_ascii_case("last-modified") {
                new_cache.last_modified = Some(v.trim().to_string());
            }
        }
    }
    Ok(FetchResult::Fresh {
        body: body.to_string(),
        cache: new_cache,
    })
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
        let status = parse_status_code(headers).unwrap_or(0);
        if matches!(status, 100 | 301 | 302 | 303 | 307 | 308) && after.starts_with("HTTP/") {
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
    fn refuses_plain_http_for_non_loopback() {
        let err = fetch_url("http://example.com/spec.json", None, None).unwrap_err();
        assert!(err.contains("https://"));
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
