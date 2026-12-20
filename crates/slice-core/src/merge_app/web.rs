//! The callback's HTTP and HTML: just enough HTTP/1.1 to serve a browser on 127.0.0.1 the form page and take
//! GitHub's redirect. GET only, a request head of at most [`MAX_HEAD`] bytes sent within [`SLOW_CLIENT`], one request
//! per connection, each connection on its own short-lived thread so an idle one can't hold up the redirect.

use super::{is_code, words};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// The most a request line and its headers may take.
const MAX_HEAD: usize = 8 * 1024;
/// How long one connection may take to send its request head.
const SLOW_CLIENT: Duration = Duration::from_secs(1);
/// The most connections served at once; more are closed unanswered.
pub(super) const MAX_CONNECTIONS: usize = 64;

/// Why the wait must end now, if it must.
pub(super) fn stopped(deadline: Instant, cancel: &AtomicBool) -> Option<String> {
    if cancel.load(Ordering::SeqCst) {
        Some("Setup was cancelled.".into())
    } else if Instant::now() >= deadline {
        Some("GitHub didn't send the new App back in time.".into())
    } else {
        None
    }
}

/// What a connection must match: the page to serve, the state GitHub must send back, and the `Host` header a
/// browser sends to this listener (`127.0.0.1:<port>`; anything else may be a DNS-rebinding page).
pub(super) struct Expect {
    pub page: String,
    pub state: String,
    pub host: String,
}

/// Answers one connection. `Some` ends the wait with GitHub's code or why there is none.
pub(super) fn serve(mut stream: TcpStream, expect: &Expect) -> Option<Result<String, String>> {
    let reply = match read_head(&mut stream) {
        Head::Complete(head) => route(&head, expect),
        Head::TooLarge => Reply::page(
            "431 Request Header Fields Too Large",
            "Too much",
            "This request is too large.",
        ),
        Head::Gone => return None,
    };
    let head = format!(
        "HTTP/1.1 {}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\
         Cache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\n",
        reply.status,
        reply.body.len()
    );
    let _ = stream
        .write_all(head.as_bytes())
        .and_then(|()| stream.write_all(reply.body.as_bytes()))
        .and_then(|()| stream.flush());
    let _ = stream.shutdown(std::net::Shutdown::Write);
    reply.outcome
}

enum Head {
    Complete(String),
    TooLarge,
    /// The client went away or was too slow.
    Gone,
}

fn read_head(stream: &mut TcpStream) -> Head {
    let deadline = Instant::now() + SLOW_CLIENT;
    if stream.set_nonblocking(false).is_err() {
        return Head::Gone;
    }
    let mut buf = Vec::new();
    let mut chunk = [0u8; 1024];
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() || stream.set_read_timeout(Some(left)).is_err() {
            return Head::Gone;
        }
        match stream.read(&mut chunk) {
            Ok(0) => return Head::Gone,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock
                        | std::io::ErrorKind::TimedOut
                        | std::io::ErrorKind::Interrupted
                ) =>
            {
                continue;
            }
            Err(_) => return Head::Gone,
        }
        if let Some(end) = find(&buf, b"\r\n\r\n").or_else(|| find(&buf, b"\n\n")) {
            if end > MAX_HEAD {
                return Head::TooLarge;
            }
            return Head::Complete(String::from_utf8_lossy(&buf[..end]).into_owned());
        }
        if buf.len() > MAX_HEAD {
            return Head::TooLarge;
        }
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

struct Reply {
    status: &'static str,
    body: String,
    outcome: Option<Result<String, String>>,
}

impl Reply {
    /// A page that keeps the wait going. `title` and `text` are trusted; callers escape anything else.
    fn page(status: &'static str, title: &str, text: &str) -> Reply {
        Reply {
            status,
            body: html(title, &format!("<h1>{title}</h1><p>{text}</p>")),
            outcome: None,
        }
    }

    fn ending(mut self, outcome: Result<String, String>) -> Reply {
        self.outcome = Some(outcome);
        self
    }
}

/// What to answer a request head with, and whether it ends the wait.
fn route(head: &str, expect: &Expect) -> Reply {
    let mut lines = head.lines();
    let line = lines.next().unwrap_or("");
    let parts: Vec<&str> = line.split_whitespace().collect();
    let [method, target, version] = parts[..] else {
        return Reply::page(
            "400 Bad Request",
            "Bad request",
            "Slice couldn't read this request.",
        );
    };
    if !version.starts_with("HTTP/1.") {
        return Reply::page(
            "400 Bad Request",
            "Bad request",
            "Slice couldn't read this request.",
        );
    }
    if method != "GET" {
        return Reply::page(
            "405 Method Not Allowed",
            "Not allowed",
            "Only GET is served here.",
        );
    }
    let host = lines.find_map(|l| {
        let (name, value) = l.split_once(':')?;
        name.trim()
            .eq_ignore_ascii_case("host")
            .then(|| value.trim())
    });
    if host != Some(expect.host.as_str()) {
        return Reply::page(
            "400 Bad Request",
            "Bad request",
            "This page only answers its own address.",
        );
    }
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    match path {
        "/" => Reply {
            status: "200 OK",
            body: expect.page.clone(),
            outcome: None,
        },
        "/done" => done(&query_pairs(query), &expect.state),
        _ => Reply::page("404 Not Found", "Not found", "Nothing is here."),
    }
}

/// GitHub's redirect: `code` and `state`, or `error` when the person stopped.
fn done(params: &[(String, String)], state: &str) -> Reply {
    let first = |key: &str| {
        params
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    };
    // Nothing ends the wait without the right state: not GitHub's `error` either, or any page that finds the port
    // could cancel the setup.
    if !first("state").is_some_and(|s| same(s, state)) {
        return Reply::page(
            "400 Bad Request",
            "Not this setup",
            "This link isn't from the setup Slice is waiting for. Start again from Slice.",
        );
    }
    if let Some(error) = first("error") {
        let said = words(first("error_description").unwrap_or(error));
        return Reply::page(
            "200 OK",
            "Setup stopped",
            &format!("GitHub said: {}. You can close this tab.", escape(&said)),
        )
        .ending(Err(format!("GitHub stopped the setup: {said}.")));
    }
    match first("code") {
        Some(code) if is_code(code) => Reply::page(
            "200 OK",
            "The merge App is created",
            "Go back to Slice (or the terminal) to finish setting it up. You can close this tab.",
        )
        .ending(Ok(code.to_string())),
        Some(_) => Reply::page(
            "400 Bad Request",
            "Setup stopped",
            "GitHub's code has characters Slice can't use. Start again from Slice.",
        )
        .ending(Err(
            "GitHub's code for the new App has characters Slice can't use.".into(),
        )),
        None => Reply::page(
            "400 Bad Request",
            "Bad request",
            "This link has no code from GitHub.",
        ),
    }
}

/// Compares the state without an early exit, so its timing doesn't tell how much of a guess was right.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0, |acc, (x, y)| acc | (x ^ y))
            == 0
}

/// A query string's pairs, decoded (`+` is a space).
fn query_pairs(query: &str) -> Vec<(String, String)> {
    query
        .split('&')
        .filter(|kv| !kv.is_empty())
        .map(|kv| {
            let (k, v) = kv.split_once('=').unwrap_or((kv, ""));
            (percent_decode(k), percent_decode(v))
        })
        .collect()
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |b: u8| (b as char).to_digit(16);
        match bytes[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < bytes.len() => match (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                (Some(h), Some(l)) => {
                    out.push((h * 16 + l) as u8);
                    i += 2;
                }
                _ => out.push(b'%'),
            },
            b => out.push(b),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Encodes everything but `A-Z a-z 0-9 - . _ ~`, for a URL's path segment or query value.
pub(super) fn percent_encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

/// A whole page; `body` is HTML the caller built from trusted or escaped text.
fn html(title: &str, body: &str) -> String {
    format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width\"><title>{title}</title>\
         <style>body{{font:16px/1.5 system-ui,sans-serif;max-width:32rem;margin:15vh auto;padding:0 1rem;\
         color:#1f2328}}h1{{font-size:1.25rem}}button{{font:inherit;padding:.4rem 1rem}}</style>\
         </head><body>{body}</body></html>"
    )
}

/// The form that posts the manifest to GitHub by itself, with a button for browsers that block that.
pub(super) fn form_page(action: &str, manifest_json: &str) -> String {
    html(
        "Create the merge App",
        &format!(
            "<h1>Create the merge App</h1><form method=\"post\" action=\"{}\">\
             <input type=\"hidden\" name=\"manifest\" value=\"{}\">\
             <p>Taking you to GitHub to create the App.</p>\
             <button type=\"submit\">Continue to GitHub</button></form>\
             <script>document.forms[0].submit()</script>",
            escape(action),
            escape(manifest_json)
        ),
    )
}

/// 32 hex digits from `/dev/urandom`, else a hash of the time, the process and a stack address.
pub(super) fn random_state() -> String {
    let mut bytes = [0u8; 16];
    let urandom = std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut bytes));
    if urandom.is_err() {
        let mut h = blake3::Hasher::new();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        h.update(&now.to_le_bytes());
        h.update(&std::process::id().to_le_bytes());
        h.update(&(&bytes as *const _ as usize).to_le_bytes());
        bytes.copy_from_slice(&h.finalize().as_bytes()[..16]);
    }
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
