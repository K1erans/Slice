//! AM-30: optional webhook deliveries. A small HTTP listener checks each delivery's `X-Hub-Signature-256` against the
//! webhook secret, drops duplicates by `X-GitHub-Delivery`, and wakes the poller for the delivery's repository.
//! Deliveries only wake the poller early: the poll still reads everything from GitHub, so a missed or forged-but-
//! rejected delivery costs at most one interval.
//!
//! - [`listen`] binds and serves in a thread of its own, one thread per connection (at most [`MAX_CONNECTIONS`];
//!   more are closed unanswered), one request per connection, [`TIMEOUT`] to send it.
//! - A POST to any path whose signature verifies gets 202, and wakes the poller unless it's a duplicate: `ping` wakes
//!   nothing, `installation` and `installation_repositories` wake every repository, anything else wakes
//!   `repository.full_name` if the body names one. A missing or wrong signature gets 401, another method 405, a
//!   malformed request 400, a body over [`MAX_BODY`] 413, a head over [`MAX_HEAD`] 431.
//! - Nothing is logged: neither the secret nor a body ever leaves this module.

use crate::Wake;
use ring::hmac;
use std::collections::{HashSet, VecDeque};
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[cfg(test)]
mod tests;

/// Connections served at once; one more is closed straight away.
pub const MAX_CONNECTIONS: usize = 16;
/// The request line and headers, in bytes.
pub const MAX_HEAD: usize = 16 * 1024;
/// The body, in bytes. The events the App wakes on are far smaller; a larger delivery is refused and costs one
/// interval. With [`MAX_CONNECTIONS`], unsigned requests can hold at most 80 MiB.
pub const MAX_BODY: usize = 5 * 1024 * 1024;
/// How long a client has to send its whole request.
pub const TIMEOUT: Duration = Duration::from_secs(10);
/// Delivery IDs remembered for de-duplication.
const REMEMBERED: usize = 1000;

/// The running listener.
pub struct Listener {
    addr: SocketAddr,
}

impl Listener {
    /// Where it listens (tests bind port 0).
    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }
}

/// Starts listening on `addr` in a thread of its own.
pub fn listen(addr: &str, secret: Vec<u8>, wake: Sender<Wake>) -> io::Result<Listener> {
    let socket = TcpListener::bind(addr)?;
    let addr = socket.local_addr()?;
    let shared = Arc::new(Shared {
        key: hmac::Key::new(hmac::HMAC_SHA256, &secret),
        seen: Mutex::new(Seen::default()),
        wake,
        active: AtomicUsize::new(0),
    });
    std::thread::Builder::new()
        .name("webhook".into())
        .spawn(move || accept(socket, shared))?;
    Ok(Listener { addr })
}

/// What every connection's thread shares.
struct Shared {
    key: hmac::Key,
    seen: Mutex<Seen>,
    wake: Sender<Wake>,
    active: AtomicUsize,
}

fn accept(socket: TcpListener, shared: Arc<Shared>) {
    for stream in socket.incoming() {
        let Ok(stream) = stream else { continue };
        if shared.active.load(Ordering::SeqCst) >= MAX_CONNECTIONS {
            continue; // dropping `stream` closes it
        }
        shared.active.fetch_add(1, Ordering::SeqCst);
        let slot = Slot(Arc::clone(&shared));
        // A thread that can't start drops its closure, and with it the slot and the connection.
        let _ = std::thread::Builder::new()
            .name("webhook-conn".into())
            .spawn(move || serve(stream, &slot));
    }
}

/// One of the [`MAX_CONNECTIONS`]; given back when the connection's thread ends.
struct Slot(Arc<Shared>);

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.active.fetch_sub(1, Ordering::SeqCst);
    }
}

fn serve(mut stream: TcpStream, slot: &Slot) {
    let shared = &slot.0;
    let deadline = Instant::now() + TIMEOUT;
    let mut conn = Conn {
        stream: &mut stream,
        deadline,
    };
    let (status, wake) = match read_request(&mut conn) {
        Ok(Some(request)) => handle(&request, &shared.key, &shared.seen),
        // The client hung up or ran out of time: nobody to answer.
        Ok(None) | Err(Answer::Silence) => return,
        Err(Answer::Status(status)) => (status, None),
    };
    if let Some(wake) = wake {
        // A poller that has gone away has no use for the wake.
        let _ = shared.wake.send(wake);
    }
    let _ = write!(
        conn.stream,
        "HTTP/1.1 {} {}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        status.code(),
        status.reason()
    );
    // Read what the client is still sending before closing, so it sees the answer instead of a reset.
    let _ = conn.stream.shutdown(std::net::Shutdown::Write);
    let mut sink = [0u8; 8192];
    let mut drained = 0;
    while drained < MAX_HEAD * 4 {
        match conn.read(&mut sink) {
            Ok(0) | Err(_) => break,
            Ok(n) => drained += n,
        }
    }
}

/// A connection whose reads all share one deadline, so a client trickling bytes can't hold a slot past it.
struct Conn<'a> {
    stream: &'a mut TcpStream,
    deadline: Instant,
}

impl Read for Conn<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let left = self.deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        self.stream.set_read_timeout(Some(left))?;
        self.stream.read(buf)
    }
}

/// The response codes the listener gives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Status {
    Accepted,
    BadRequest,
    Unauthorized,
    MethodNotAllowed,
    ContentTooLarge,
    HeadTooLarge,
}

impl Status {
    fn code(self) -> u16 {
        match self {
            Status::Accepted => 202,
            Status::BadRequest => 400,
            Status::Unauthorized => 401,
            Status::MethodNotAllowed => 405,
            Status::ContentTooLarge => 413,
            Status::HeadTooLarge => 431,
        }
    }

    fn reason(self) -> &'static str {
        match self {
            Status::Accepted => "Accepted",
            Status::BadRequest => "Bad Request",
            Status::Unauthorized => "Unauthorized",
            Status::MethodNotAllowed => "Method Not Allowed",
            Status::ContentTooLarge => "Content Too Large",
            Status::HeadTooLarge => "Request Header Fields Too Large",
        }
    }
}

/// Why a request wasn't read whole: answer with a status, or just close.
enum Answer {
    Status(Status),
    Silence,
}

/// A POST read whole: its headers (names lowercased, values trimmed) and raw body.
struct Request {
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Request {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }
}

/// Reads one request. `Ok(None)` when the client closed before sending anything.
fn read_request(conn: &mut impl Read) -> Result<Option<Request>, Answer> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    let head_end = loop {
        if let Some(i) = find(&buf, b"\r\n\r\n") {
            break i;
        }
        if buf.len() > MAX_HEAD {
            return Err(Answer::Status(Status::HeadTooLarge));
        }
        match conn.read(&mut chunk) {
            Ok(0) if buf.is_empty() => return Ok(None),
            Ok(0) | Err(_) => return Err(Answer::Silence),
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    };
    if head_end > MAX_HEAD {
        return Err(Answer::Status(Status::HeadTooLarge));
    }
    let (method, headers) = parse_head(&buf[..head_end]).map_err(Answer::Status)?;
    if method != "POST" {
        return Err(Answer::Status(Status::MethodNotAllowed));
    }
    let length = body_length(&headers).map_err(Answer::Status)?;
    let mut body = buf.split_off(head_end + 4);
    body.truncate(length);
    if body.len() < length {
        let missing = (length - body.len()) as u64;
        let read = conn
            .by_ref()
            .take(missing)
            .read_to_end(&mut body)
            .map_err(|_| Answer::Silence)?;
        if read as u64 != missing {
            return Err(Answer::Silence);
        }
    }
    Ok(Some(Request { headers, body }))
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// The method and headers of a request head (without its closing blank line).
fn parse_head(head: &[u8]) -> Result<(String, Vec<(String, String)>), Status> {
    let head = std::str::from_utf8(head).map_err(|_| Status::BadRequest)?;
    let mut lines = head.split("\r\n");
    let request_line = lines.next().unwrap_or_default();
    let parts: Vec<&str> = request_line.split(' ').collect();
    let [method, target, version] = parts[..] else {
        return Err(Status::BadRequest);
    };
    if method.is_empty() || target.is_empty() || !version.starts_with("HTTP/1.") {
        return Err(Status::BadRequest);
    }
    let headers = lines
        .map(|line| {
            let (name, value) = line.split_once(':').ok_or(Status::BadRequest)?;
            let name = name.trim();
            if name.is_empty() {
                return Err(Status::BadRequest);
            }
            Ok((name.to_ascii_lowercase(), value.trim().to_string()))
        })
        .collect::<Result<_, _>>()?;
    Ok((method.to_string(), headers))
}

/// The body's length from `Content-Length` (0 without one). Chunked bodies aren't supported: GitHub doesn't send them.
fn body_length(headers: &[(String, String)]) -> Result<usize, Status> {
    if headers.iter().any(|(n, _)| n == "transfer-encoding") {
        return Err(Status::BadRequest);
    }
    let mut lengths = headers
        .iter()
        .filter(|(n, _)| n == "content-length")
        .map(|(_, v)| v);
    let length = match (lengths.next(), lengths.next()) {
        (None, _) => 0,
        (Some(v), None) => v.parse::<u64>().map_err(|_| Status::BadRequest)?,
        (Some(_), Some(_)) => return Err(Status::BadRequest),
    };
    if length > MAX_BODY as u64 {
        return Err(Status::ContentTooLarge);
    }
    Ok(length as usize)
}

/// The answer to a whole POST, and whom to wake: the signature first (outside the lock, so one large body doesn't hold
/// up other deliveries), then duplicates, then the event.
fn handle(request: &Request, key: &hmac::Key, seen: &Mutex<Seen>) -> (Status, Option<Wake>) {
    let signed = request
        .header("x-hub-signature-256")
        .and_then(|v| v.strip_prefix("sha256="))
        .and_then(decode_hex)
        .is_some_and(|tag| hmac::verify(key, &request.body, &tag).is_ok());
    if !signed {
        return (Status::Unauthorized, None);
    }
    let fresh = match request
        .header("x-github-delivery")
        .filter(|id| !id.is_empty())
    {
        Some(id) => seen.lock().unwrap_or_else(|e| e.into_inner()).insert(id),
        None => true,
    };
    let wake = match request.header("x-github-event") {
        _ if !fresh => None,
        Some("ping") | None => None,
        Some("installation" | "installation_repositories") => Some(Wake::All),
        Some(_) => serde_json::from_slice::<serde_json::Value>(&request.body)
            .ok()
            .and_then(|v| {
                v["repository"]["full_name"]
                    .as_str()
                    .map(|s| Wake::Repo(s.to_string()))
            }),
    };
    (Status::Accepted, wake)
}

fn decode_hex(hex: &str) -> Option<Vec<u8>> {
    if hex.is_empty() || !hex.len().is_multiple_of(2) {
        return None;
    }
    (0..hex.len())
        .step_by(2)
        .map(|i| {
            let pair = hex
                .get(i..i + 2)
                .filter(|p| p.bytes().all(|b| b.is_ascii_hexdigit()))?;
            u8::from_str_radix(pair, 16).ok()
        })
        .collect()
}

/// The last [`REMEMBERED`] delivery IDs.
#[derive(Default)]
struct Seen {
    order: VecDeque<String>,
    ids: HashSet<String>,
}

impl Seen {
    /// Remembers `id`; false when it was already remembered.
    fn insert(&mut self, id: &str) -> bool {
        if self.ids.contains(id) {
            return false;
        }
        if self.order.len() == REMEMBERED
            && let Some(oldest) = self.order.pop_front()
        {
            self.ids.remove(&oldest);
        }
        self.order.push_back(id.to_string());
        self.ids.insert(id.to_string());
        true
    }
}
