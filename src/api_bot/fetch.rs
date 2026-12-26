//! Safe desktop fallback HTTP fetcher via system `curl` (matching `src/jev.rs` so `slice` stays zero-HTTP-dep).
//!
//! - Public HTTPS-only in production (`allow_loopback` enabled only under `cfg(test)`).
//! - Enforces `proto = "=https"` and `proto-redir = "=https"` in production so redirects can never downgrade to
//!   `http://169.254.169.254` or `file://`.
//! - Rejects `\r`, `\n`, `\0` in URLs, bearer tokens, ETags, and Last-Modified headers so curl `--config -`
//!   directives can never be injected.
//! - Caps streamed stdout reading to 25 MiB + header slack so chunked/HTTP2 responses can never OOM Slice.

use crate::api_bot::store::DesktopHttpCache;
use slice_core::api_bot::safe_spec_url;
use std::io::{Read, Write};
use std::process::{Command, Stdio};

const MAX_BYTES: usize = 25 << 20;
const HEADER_SLACK: usize = 65_536;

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
    let scrub = |s: String| match bearer_token {
        Some(tok) if !tok.is_empty() => s.replace(tok, "<secret>"),
        _ => s,
    };

    let mut cfg = String::new();
    cfg.push_str(&format!("url = \"{}\"\n", escape(url)));
    if allow_loopback {
        cfg.push_str("proto = \"=http,https\"\n");
        cfg.push_str("proto-redir = \"=http,https\"\n");
    } else {
        cfg.push_str("proto = \"=https\"\n");
        cfg.push_str("proto-redir = \"=https\"\n");
    }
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
        if has_control_or_newline(tok) {
            return Err("Refusing auth token containing control characters or newlines.".into());
        }
        cfg.push_str(&format!(
            "header = \"Authorization: Bearer {}\"\n",
            escape(tok)
        ));
    }
    if let Some(c) = cache {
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
    Ok(FetchResult::Fresh {
        body: body.to_string(),
        cache: new_cache,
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
    fn refuses_plain_http_ssrf_and_curl_config_newline_injection() {
        assert!(fetch_url("http://example.com/spec.json", None, None).is_err());
        // Finding #1: newline injection in loopback URL or bearer token must fail before invoking curl!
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
        // Finding #2: production mode (allow_loopback = false) blocks loopback and metadata IPs
        assert!(fetch_url_with("http://127.0.0.1:8080/admin", None, None, false).is_err());
        assert!(
            fetch_url_with("https://169.254.169.254/latest/meta-data/", None, None, false).is_err()
        );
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
