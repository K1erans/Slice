//! GitHub's REST and GraphQL APIs, as a self-hosted Slice GitHub App or one of its installations.
//!
//! One [`Github`] per process. Every GET is conditional: the client keeps each URL's ETag and body, sends
//! `If-None-Match`, and serves the kept body when GitHub answers 304 Not Modified, which costs nothing against the
//! rate limit. It keeps the 20,000 most recently used URLs, and at most 64 MiB of their bodies, so a service running
//! for months stays bounded. Writes ([`Github::send`]) and GraphQL are never cached.
//!
//! When GitHub says a credential hit its rate limit (403 or 429 with `x-ratelimit-remaining: 0` or `retry-after`),
//! the client sends nothing more with that credential (the App's JWT, or one installation's token) until the reset,
//! at most an hour: each such request fails at once with [`Error::RateLimited`].
//!
//! Secrets (the App's JWT, installation tokens) only ever travel in the `Authorization` header. No error, log line
//! or `Debug` output holds one: [`Error`] carries GitHub's own `message`, never a request header.

use serde_json::Value;
use std::collections::HashMap;
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[cfg(test)]
mod tests;

/// The most of one reply the client reads. GitHub's pages of 100 pull requests or files stay far below this.
const MAX_REPLY: u64 = 32 << 20;
/// One request's whole time limit.
const TIMEOUT: Duration = Duration::from_secs(30);
/// Pages [`Github::get_all`] follows before giving up on a list.
const MAX_PAGES: usize = 50;
/// URLs whose last 200 is kept; past this the least recently used is dropped.
const MAX_CACHED: usize = 20_000;
/// Bytes of kept bodies (as GitHub sent them); past this the least recently used are dropped.
const MAX_CACHED_BYTES: usize = 64 << 20;
/// The longest the client waits out a rate limit before trying again.
const MAX_WAIT: i64 = 3600;
/// The wait when GitHub signals a rate limit without saying until when.
const DEFAULT_WAIT: i64 = 60;

/// The HTTP client for one GitHub (`https://api.github.com`, or a test's fake).
pub struct Github {
    base: String,
    agent: ureq::Agent,
    cache: Mutex<Cache>,
    /// Credential (see [`credential`]) -> when its rate limit lifts, Unix seconds.
    limits: Mutex<HashMap<String, i64>>,
    sent: AtomicU64,
    not_modified: AtomicU64,
}

/// How a request authenticates.
#[derive(Clone, Copy)]
pub enum Auth<'a> {
    /// As the App itself: a JWT from [`crate::auth::jwt`].
    Jwt(&'a str),
    /// As one installation.
    Token(&'a Token),
    /// Anonymous.
    None,
}

/// An installation access token. Its text only leaves through [`Token::secret`], for the `Authorization` header.
#[derive(Clone, PartialEq, Eq)]
pub struct Token {
    secret: String,
    /// When GitHub stops accepting it, in Unix seconds.
    pub expires_at: i64,
}

impl Token {
    /// A token GitHub issued.
    pub fn new(secret: impl Into<String>, expires_at: i64) -> Token {
        Token {
            secret: secret.into(),
            expires_at,
        }
    }

    /// The token's text, for the `Authorization` header only.
    pub fn secret(&self) -> &str {
        &self.secret
    }
}

impl fmt::Debug for Token {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "Token(…, expires_at: {})", self.expires_at)
    }
}

/// One answer from GitHub.
#[derive(Clone, Debug, PartialEq)]
pub struct Reply {
    /// The HTTP status. 200 for a body served from the cache after a 304.
    pub status: u16,
    /// The JSON body; `Null` when there was none.
    pub body: Value,
    /// False when GitHub said Not Modified and `body` is the kept copy.
    pub fresh: bool,
}

/// Why a request failed. Its text is safe to log and to show on a check run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// GitHub couldn't be reached, or the connection broke.
    Network(String),
    /// GitHub answered with an error status; `message` is GitHub's own.
    Status { status: u16, message: String },
    /// A GraphQL query came back with errors.
    Graphql(String),
    /// The reply wasn't the JSON expected.
    Decode(String),
    /// GitHub's rate limit for this credential holds until `until` (Unix seconds); nothing is sent before then.
    RateLimited { until: i64 },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Error::Network(e) => write!(f, "Couldn't reach GitHub: {e}"),
            Error::Status { status, message } if message.is_empty() => {
                write!(f, "GitHub answered HTTP {status}")
            }
            Error::Status { status, message } => {
                write!(f, "GitHub answered HTTP {status}: {message}")
            }
            Error::Graphql(e) => write!(f, "GitHub's GraphQL API said: {e}"),
            Error::Decode(e) => write!(f, "Couldn't read GitHub's reply: {e}"),
            Error::RateLimited { until } => {
                write!(f, "GitHub's rate limit: waiting until {}", utc(*until))
            }
        }
    }
}

impl std::error::Error for Error {}

/// Requests sent so far, for logs and tests.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    /// Every request that reached GitHub.
    pub sent: u64,
    /// Of those, GETs GitHub answered with 304 Not Modified.
    pub not_modified: u64,
}

impl Github {
    /// A client for `base`, such as `https://api.github.com`, with the default user agent. Redirects are not
    /// followed.
    pub fn new(base: &str) -> Github {
        Github::with_user_agent(base, "slice-app")
    }

    /// A client for `base` sending `user_agent` as its `User-Agent` header. Redirects are not followed.
    pub fn with_user_agent(base: &str, user_agent: &str) -> Github {
        Github {
            base: base.trim_end_matches('/').to_string(),
            agent: agent(user_agent, TIMEOUT),
            cache: Mutex::new(Cache::default()),
            limits: Mutex::new(HashMap::new()),
            sent: AtomicU64::new(0),
            not_modified: AtomicU64::new(0),
        }
    }

    /// A conditional GET of `path` (`/repos/o/r/pulls?state=open`), or of a full URL under the base. Any status but
    /// 200 and 304 is an [`Error::Status`].
    pub fn get(&self, auth: Auth, path: &str) -> Result<Reply, Error> {
        self.page(auth, path).map(|(reply, _)| reply)
    }

    /// Every page of a list: follows `Link: rel="next"` up to 50 pages. A page that is an object (such as
    /// `/installation/repositories`, `{"repositories": [...]}`, or `/commits/{sha}/check-runs`) contributes the
    /// first array-valued field it holds. The flag is true when any page was fresh.
    pub fn get_all(&self, auth: Auth, path: &str) -> Result<(Vec<Value>, bool), Error> {
        let mut items = Vec::new();
        let mut fresh = false;
        let mut next = Some(path.to_string());
        let mut pages = 0;
        while let Some(page) = next.take() {
            pages += 1;
            if pages > MAX_PAGES {
                return Err(Error::Decode(format!(
                    "more than {MAX_PAGES} pages at {path}"
                )));
            }
            let (reply, link) = self.page(auth, &page)?;
            fresh |= reply.fresh;
            match reply.body {
                Value::Array(list) => items.extend(list),
                Value::Object(map) => {
                    if let Some(Value::Array(list)) =
                        map.into_iter().map(|(_, v)| v).find(Value::is_array)
                    {
                        items.extend(list);
                    }
                }
                other => {
                    return Err(Error::Decode(format!(
                        "expected a list at {path}, got {other}"
                    )));
                }
            }
            next = link;
        }
        Ok((items, fresh))
    }

    /// A conditional GET and its `next` page link, kept with the body since a 304 doesn't repeat it.
    fn page(&self, auth: Auth, path: &str) -> Result<(Reply, Option<String>), Error> {
        let url = self.url(path)?;
        let key = format!("{}{url}", kind(auth));
        let etag = self.cache().get(&key).map(|c| c.etag.clone());
        let (status, headers, body) = self.call("GET", &url, auth, etag.as_deref(), None)?;
        match status {
            304 => {
                self.not_modified.fetch_add(1, Ordering::Relaxed);
                match self.cache().get(&key) {
                    Some(kept) => Ok((
                        Reply {
                            status: 200,
                            body: kept.body.clone(),
                            fresh: false,
                        },
                        kept.next.clone(),
                    )),
                    None => Err(Error::Decode(
                        "GitHub said Not Modified for a page never read".into(),
                    )),
                }
            }
            200 => {
                let size = body.len();
                let body = json(&body)?;
                let kept = headers.etag.map(|etag| Cached {
                    etag,
                    size,
                    body: body.clone(),
                    next: headers.next.clone(),
                    used: 0,
                });
                self.cache().put(key, kept);
                let reply = Reply {
                    status,
                    body,
                    fresh: true,
                };
                Ok((reply, headers.next))
            }
            _ => Err(status_error(
                status,
                &serde_json::from_str(&body).unwrap_or(Value::Null),
            )),
        }
    }

    /// POST, PATCH or PUT `body` to `path`. Never cached. Every HTTP status is `Ok`: callers decide what a 409 or a
    /// 422 means. Only a broken connection, a body that isn't JSON or a rate limit is an error.
    pub fn send(&self, auth: Auth, method: &str, path: &str, body: &Value) -> Result<Reply, Error> {
        let url = self.url(path)?;
        let (status, _, text) = self.call(method, &url, auth, None, Some(body))?;
        let body = if text.trim().is_empty() {
            Value::Null
        } else {
            json(&text)?
        };
        Ok(Reply {
            status,
            body,
            fresh: true,
        })
    }

    /// A GraphQL query. Returns `data`; GitHub's `errors` become [`Error::Graphql`].
    pub fn graphql(&self, auth: Auth, query: &str, variables: Value) -> Result<Value, Error> {
        let body = serde_json::json!({ "query": query, "variables": variables });
        let reply = self.send(auth, "POST", "/graphql", &body)?;
        if reply.status != 200 {
            return Err(status_error(reply.status, &reply.body));
        }
        if let Some(errors) = reply
            .body
            .get("errors")
            .and_then(Value::as_array)
            .filter(|e| !e.is_empty())
        {
            let text: Vec<&str> = errors
                .iter()
                .filter_map(|e| e["message"].as_str())
                .collect();
            return Err(Error::Graphql(text.join("; ")));
        }
        match reply.body.get("data") {
            Some(data) if !data.is_null() => Ok(data.clone()),
            _ => Err(Error::Decode("GraphQL reply without data".into())),
        }
    }

    /// When `auth`'s rate limit lifts, while it holds.
    pub fn limited(&self, auth: Auth) -> Option<i64> {
        let now = crate::now();
        let mut limits = self.limits.lock().unwrap_or_else(|e| e.into_inner());
        let key = credential(auth);
        match limits.get(&key) {
            Some(&until) if until > now => Some(until),
            Some(_) => {
                limits.remove(&key);
                None
            }
            None => None,
        }
    }

    /// Requests sent so far.
    pub fn requests(&self) -> Stats {
        Stats {
            sent: self.sent.load(Ordering::Relaxed),
            not_modified: self.not_modified.load(Ordering::Relaxed),
        }
    }

    fn url(&self, path: &str) -> Result<String, Error> {
        if path.starts_with('/') {
            Ok(format!("{}{path}", self.base))
        } else if path.starts_with(&format!("{}/", self.base)) {
            Ok(path.to_string())
        } else {
            // Never send credentials anywhere but the configured API.
            Err(Error::Decode(format!(
                "refusing a URL outside {}",
                self.base
            )))
        }
    }

    fn cache(&self) -> std::sync::MutexGuard<'_, Cache> {
        self.cache.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn call(
        &self,
        method: &str,
        url: &str,
        auth: Auth,
        etag: Option<&str>,
        body: Option<&Value>,
    ) -> Result<(u16, Headers, String), Error> {
        if let Some(until) = self.limited(auth) {
            return Err(Error::RateLimited { until });
        }
        let authorization = match auth {
            Auth::Jwt(jwt) => Some(format!("Bearer {jwt}")),
            Auth::Token(token) => Some(format!("token {}", token.secret())),
            Auth::None => None,
        };
        macro_rules! headers {
            ($req:expr) => {{
                let mut req = $req
                    .header("Accept", "application/vnd.github+json")
                    .header("X-GitHub-Api-Version", "2022-11-28");
                if let Some(a) = &authorization {
                    req = req.header("Authorization", a);
                }
                if let Some(e) = etag {
                    req = req.header("If-None-Match", e);
                }
                req
            }};
        }
        let empty = Value::Object(Default::default());
        let result = match method {
            "GET" => headers!(self.agent.get(url)).call(),
            "POST" => headers!(self.agent.post(url)).send_json(body.unwrap_or(&empty)),
            "PATCH" => headers!(self.agent.patch(url)).send_json(body.unwrap_or(&empty)),
            "PUT" => headers!(self.agent.put(url)).send_json(body.unwrap_or(&empty)),
            other => return Err(Error::Decode(format!("unsupported method {other}"))),
        };
        self.sent.fetch_add(1, Ordering::Relaxed);
        let mut response = result.map_err(|e| Error::Network(e.to_string()))?;
        let status = response.status().as_u16();
        let header = |name: &str| -> Option<String> {
            let value = response.headers().get(name)?;
            value.to_str().ok().map(str::to_string)
        };
        let headers = Headers {
            etag: header("etag"),
            next: header("link").and_then(|l| next_link(&l)),
        };
        let (remaining, reset, retry_after) = (
            header("x-ratelimit-remaining"),
            header("x-ratelimit-reset"),
            header("retry-after"),
        );
        let text = response
            .body_mut()
            .with_config()
            .limit(MAX_REPLY)
            .read_to_string()
            .map_err(|e| Error::Network(e.to_string()))?;
        if matches!(status, 403 | 429) {
            let body = serde_json::from_str(&text).unwrap_or(Value::Null);
            let message = body["message"].as_str().unwrap_or_default();
            if let Some(until) = rate_limit_until(
                status,
                remaining.as_deref(),
                reset.as_deref(),
                retry_after.as_deref(),
                message,
                crate::now(),
            ) {
                let mut limits = self.limits.lock().unwrap_or_else(|e| e.into_inner());
                limits.insert(credential(auth), until);
                return Err(Error::RateLimited { until });
            }
        }
        Ok((status, headers, text))
    }
}

/// HTTP agent configuration with Slice's TLS setup: rustls on ring, webpki roots, no redirects, HTTP errors as
/// replies, `user_agent` as its `User-Agent`, and `timeout` for each whole request.
pub fn agent_config(user_agent: &str, timeout: Duration) -> ureq::config::Config {
    // ring, not aws-lc: it builds for static musl without cmake, and it is the crate the JWT and webhook
    // signatures already use. rustls deprecates its ring provider only for lacking post-quantum key exchange.
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    ureq::Agent::config_builder()
        .http_status_as_error(false)
        .max_redirects(0)
        .max_redirects_will_error(false)
        .timeout_global(Some(timeout))
        .user_agent(user_agent)
        .tls_config(
            ureq::tls::TlsConfig::builder()
                .unversioned_rustls_crypto_provider(provider)
                .build(),
        )
        .build()
}

/// An HTTP agent with Slice's TLS setup: rustls on ring, webpki roots, no redirects, HTTP errors as replies,
/// `user_agent` as its `User-Agent`, and `timeout` for each whole request.
pub fn agent(user_agent: &str, timeout: Duration) -> ureq::Agent {
    agent_config(user_agent, timeout).into()
}

/// GitHub's timestamps (`2026-12-19T02:15:11Z`, RFC 3339 with an optional fraction and offset) in Unix seconds.
/// `None` for anything else.
pub fn unix_time(text: &str) -> Option<i64> {
    let b = text.trim().as_bytes();
    let num = |r: std::ops::Range<usize>| -> Option<i64> {
        let s = std::str::from_utf8(b.get(r)?).ok()?;
        s.bytes()
            .all(|c| c.is_ascii_digit())
            .then(|| s.parse().ok())?
    };
    if b.len() < 20
        || b[4] != b'-'
        || b[7] != b'-'
        || !matches!(b[10], b'T' | b't' | b' ')
        || b[13] != b':'
        || b[16] != b':'
    {
        return None;
    }
    let (y, mo, d, h, mi, se) = (
        num(0..4)?,
        num(5..7)?,
        num(8..10)?,
        num(11..13)?,
        num(14..16)?,
        num(17..19)?,
    );
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || se > 60 {
        return None;
    }
    let mut rest = &b[19..];
    if rest.first() == Some(&b'.') {
        let digits = rest[1..].iter().take_while(|c| c.is_ascii_digit()).count();
        if digits == 0 {
            return None;
        }
        rest = &rest[1 + digits..];
    }
    let offset = match rest {
        [b'Z' | b'z'] => 0,
        [sign @ (b'+' | b'-'), h1, h2, b':', m1, m2] => {
            let part = |a: u8, b: u8| -> Option<i64> {
                (a.is_ascii_digit() && b.is_ascii_digit())
                    .then(|| i64::from(a - b'0') * 10 + i64::from(b - b'0'))
            };
            let secs = part(*h1, *h2)? * 3600 + part(*m1, *m2)? * 60;
            if *sign == b'+' { secs } else { -secs }
        }
        _ => return None,
    };
    // Days from civil (Howard Hinnant's algorithm).
    let y = if mo <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (mo + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(days * 86_400 + h * 3600 + mi * 60 + se - offset)
}

/// URL and credential kind -> the last 200 that had an ETag, the least recently used dropped past [`MAX_CACHED`]
/// entries or [`MAX_CACHED_BYTES`].
#[derive(Default)]
struct Cache {
    entries: HashMap<String, Cached>,
    /// The sum of the entries' sizes.
    bytes: usize,
    /// Counts uses; each entry holds the count at its last use.
    uses: u64,
}

struct Cached {
    etag: String,
    /// The body's length as GitHub sent it, measured once.
    size: usize,
    body: Value,
    /// The `next` page link of that 200.
    next: Option<String>,
    used: u64,
}

impl Cache {
    /// `key`'s entry, now its most recently used.
    fn get(&mut self, key: &str) -> Option<&Cached> {
        self.uses += 1;
        let entry = self.entries.get_mut(key)?;
        entry.used = self.uses;
        Some(entry)
    }

    /// Keeps `entry` under `key`, or forgets `key` when `None` (a 200 without an ETag).
    fn put(&mut self, key: String, entry: Option<Cached>) {
        if let Some(old) = self.entries.remove(&key) {
            self.bytes -= old.size;
        }
        let Some(mut entry) = entry else {
            return;
        };
        while !self.entries.is_empty()
            && (self.entries.len() >= MAX_CACHED || self.bytes + entry.size > MAX_CACHED_BYTES)
        {
            let oldest = self
                .entries
                .iter()
                .min_by_key(|(_, c)| c.used)
                .map(|(k, _)| k.clone());
            if let Some(old) = oldest.and_then(|k| self.entries.remove(&k)) {
                self.bytes -= old.size;
            }
        }
        self.uses += 1;
        entry.used = self.uses;
        self.bytes += entry.size;
        self.entries.insert(key, entry);
    }
}

struct Headers {
    etag: Option<String>,
    next: Option<String>,
}

/// When a `status` reply with these rate-limit headers and GitHub's `message` lets the credential send again, or
/// `None` when it isn't a rate limit. `retry-after` (seconds) wins, then `x-ratelimit-reset` (Unix seconds) when
/// `x-ratelimit-remaining` is 0; a limit GitHub signals without a usable time waits [`DEFAULT_WAIT`]. Always at least
/// a second ahead of `now`, at most [`MAX_WAIT`].
pub(crate) fn rate_limit_until(
    status: u16,
    remaining: Option<&str>,
    reset: Option<&str>,
    retry_after: Option<&str>,
    message: &str,
    now: i64,
) -> Option<i64> {
    if !matches!(status, 403 | 429) {
        return None;
    }
    let exhausted = remaining.is_some_and(|r| r.trim() == "0");
    let retry_after = retry_after.and_then(|r| {
        let r = r.trim();
        // Seconds; a number too long to parse is "a long time".
        match r.parse::<u64>() {
            Ok(secs) => Some(i64::try_from(secs).unwrap_or(i64::MAX)),
            Err(_) if !r.is_empty() && r.bytes().all(|b| b.is_ascii_digit()) => Some(i64::MAX),
            Err(_) => None,
        }
    });
    let reset = reset.and_then(|r| r.trim().parse::<i64>().ok());
    let until = if let Some(secs) = retry_after {
        now.saturating_add(secs)
    } else if exhausted {
        reset.unwrap_or(now + DEFAULT_WAIT)
    } else if status == 429
        || message
            .to_ascii_lowercase()
            .contains("secondary rate limit")
    {
        now + DEFAULT_WAIT
    } else {
        return None;
    };
    Some(until.clamp(now + 1, now + MAX_WAIT))
}

/// Unix seconds as `2026-12-19 03:04:05 UTC`.
fn utc(secs: i64) -> String {
    let (days, rest) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Civil from days (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02} UTC",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60
    )
}

/// A credential's key for its rate limit: the App, one installation (its token's hash: the token itself is never
/// kept outside [`Token`]), or anonymous.
fn credential(auth: Auth) -> String {
    use std::hash::{Hash, Hasher};
    match auth {
        Auth::Jwt(_) => "app".into(),
        Auth::Token(token) => {
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            token.secret().hash(&mut hasher);
            format!("installation {:x}", hasher.finish())
        }
        Auth::None => "anonymous".into(),
    }
}

/// Cache keys keep the App's and installations' reads apart: the same URL can answer differently.
fn kind(auth: Auth) -> &'static str {
    match auth {
        Auth::Jwt(_) => "app ",
        Auth::Token(_) => "installation ",
        Auth::None => "anonymous ",
    }
}

fn json(text: &str) -> Result<Value, Error> {
    serde_json::from_str(text).map_err(|e| Error::Decode(e.to_string()))
}

/// An error status with GitHub's `message` from `body`, or an empty message when it sent none.
pub fn status_error(status: u16, body: &Value) -> Error {
    let message = body["message"].as_str().unwrap_or_default().to_string();
    Error::Status { status, message }
}

/// The `rel="next"` URL of a `Link` header.
fn next_link(link: &str) -> Option<String> {
    link.split(',').find_map(|part| {
        let (url, params) = part.split_once(';')?;
        params
            .split(';')
            .any(|p| p.trim() == "rel=\"next\"")
            .then(|| {
                url.trim()
                    .trim_start_matches('<')
                    .trim_end_matches('>')
                    .to_string()
            })
    })
}
