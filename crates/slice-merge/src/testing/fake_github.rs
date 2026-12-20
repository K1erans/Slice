//! A fake GitHub (and stand-in Jev) for tests: a local HTTP/1.1 server that answers canned JSON per route, with
//! ETags and 304s, and records every request.
//!
//! Self-contained (std and serde_json only), so `tests/*.rs` can include it with `#[path]`.
//!
//! ```ignore
//! let gh = FakeGithub::start();
//! gh.route("GET", "/repos/o/r", 200, json!({"default_branch": "main"}));
//! gh.route_with("POST", "/graphql", |req| Response::json(200, json!({"data": {}})));
//! // ... point the client at gh.url ...
//! assert_eq!(gh.requests_to("PUT", "/repos/o/r/pulls/1/merge").len(), 1);
//! ```
//!
//! Routing: an exact match on method and path with its query string wins, then method and path without the query.
//! Anything else answers 404 `{"message": "Not Found"}`. A canned GET answers 304 when `If-None-Match` carries its
//! ETag; the ETag changes whenever the route's body changes.

#![allow(dead_code)]

use serde_json::Value;
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// One request the fake received.
#[derive(Clone, Debug)]
pub struct Request {
    /// `GET`, `POST`, ...
    pub method: String,
    /// The path with its query string, as sent.
    pub path: String,
    /// Header names lowercased.
    pub headers: Vec<(String, String)>,
    /// The body as text.
    pub body: String,
}

impl Request {
    /// The first header called `name` (any case).
    pub fn header(&self, name: &str) -> Option<&str> {
        let name = name.to_ascii_lowercase();
        self.headers
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, v)| v.as_str())
    }

    /// The body as JSON; `Null` when it isn't.
    pub fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or(Value::Null)
    }

    /// The path without its query string.
    pub fn path_only(&self) -> &str {
        self.path.split('?').next().unwrap_or(&self.path)
    }
}

/// One answer.
#[derive(Clone, Debug)]
pub struct Response {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

impl Response {
    /// `body` as JSON with `status`.
    pub fn json(status: u16, body: Value) -> Response {
        Response {
            status,
            headers: vec![("Content-Type".into(), "application/json".into())],
            body: body.to_string(),
        }
    }

    /// The same response with one more header.
    pub fn with_header(mut self, name: &str, value: &str) -> Response {
        self.headers.push((name.into(), value.into()));
        self
    }
}

type Handler = Arc<dyn Fn(&Request) -> Response + Send + Sync>;

enum Route {
    Canned {
        status: u16,
        body: Value,
        headers: Vec<(String, String)>,
    },
    Handler(Handler),
}

#[derive(Default)]
struct State {
    routes: HashMap<(String, String), Route>,
    requests: Vec<Request>,
}

/// The running fake. It stops when the test process ends.
pub struct FakeGithub {
    /// `http://127.0.0.1:<port>`, the base URL to give the client.
    pub url: String,
    state: Arc<Mutex<State>>,
}

impl FakeGithub {
    /// Starts a fake on a free local port.
    pub fn start() -> FakeGithub {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind a local port");
        let url = format!("http://{}", listener.local_addr().expect("local addr"));
        let state = Arc::new(Mutex::new(State::default()));
        let shared = state.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let state = shared.clone();
                std::thread::spawn(move || serve(stream, state));
            }
        });
        FakeGithub { url, state }
    }

    /// Answers `method path` with `status` and `body` from now on, replacing any earlier route.
    pub fn route(&self, method: &str, path: &str, status: u16, body: Value) {
        self.insert(
            method,
            path,
            Route::Canned {
                status,
                body,
                headers: vec![],
            },
        );
    }

    /// As [`FakeGithub::route`], with extra response headers (such as `Link`).
    pub fn route_headers(
        &self,
        method: &str,
        path: &str,
        status: u16,
        body: Value,
        headers: &[(&str, &str)],
    ) {
        let headers = headers
            .iter()
            .map(|(n, v)| (n.to_string(), v.to_string()))
            .collect();
        self.insert(
            method,
            path,
            Route::Canned {
                status,
                body,
                headers,
            },
        );
    }

    /// Answers `method path` by calling `handler` from now on. No ETags: the handler decides.
    pub fn route_with(
        &self,
        method: &str,
        path: &str,
        handler: impl Fn(&Request) -> Response + Send + Sync + 'static,
    ) {
        self.insert(method, path, Route::Handler(Arc::new(handler)));
    }

    /// Removes a route: it answers 404 again.
    pub fn unroute(&self, method: &str, path: &str) {
        self.lock()
            .routes
            .remove(&(method.to_string(), path.to_string()));
    }

    /// Every request so far, oldest first.
    pub fn requests(&self) -> Vec<Request> {
        self.lock().requests.clone()
    }

    /// Requests to `method path` (query string ignored when `path` has none).
    pub fn requests_to(&self, method: &str, path: &str) -> Vec<Request> {
        self.requests()
            .into_iter()
            .filter(|r| {
                r.method == method
                    && (r.path == path || (!path.contains('?') && r.path_only() == path))
            })
            .collect()
    }

    /// Forgets the requests so far.
    pub fn clear_requests(&self) {
        self.lock().requests.clear();
    }

    fn insert(&self, method: &str, path: &str, route: Route) {
        self.lock()
            .routes
            .insert((method.to_string(), path.to_string()), route);
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// The ETag a canned body gets: a hash of its text.
fn etag(body: &str) -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    body.hash(&mut h);
    format!("\"{:016x}\"", h.finish())
}

fn answer(state: &Mutex<State>, req: &Request) -> Response {
    let handler = {
        let mut state = state.lock().unwrap_or_else(|e| e.into_inner());
        state.requests.push(req.clone());
        let route = state
            .routes
            .get(&(req.method.clone(), req.path.clone()))
            .or_else(|| {
                state
                    .routes
                    .get(&(req.method.clone(), req.path_only().to_string()))
            });
        match route {
            None => return Response::json(404, serde_json::json!({"message": "Not Found"})),
            Some(Route::Canned {
                status,
                body,
                headers,
            }) => {
                let text = body.to_string();
                let tag = etag(&text);
                if req.method == "GET"
                    && *status == 200
                    && req.header("if-none-match") == Some(tag.as_str())
                {
                    return Response {
                        status: 304,
                        headers: vec![("ETag".into(), tag)],
                        body: String::new(),
                    };
                }
                let mut response = Response::json(*status, body.clone());
                response.headers.extend(headers.iter().cloned());
                if req.method == "GET" && *status == 200 {
                    response.headers.push(("ETag".into(), tag));
                }
                return response;
            }
            Some(Route::Handler(h)) => h.clone(),
        }
    };
    handler(req)
}

fn serve(stream: TcpStream, state: Arc<Mutex<State>>) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
    let mut writer = match stream.try_clone() {
        Ok(w) => w,
        Err(_) => return,
    };
    let mut reader = BufReader::new(stream);
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            return;
        }
        let mut parts = line.split_whitespace();
        let (method, path) = match (parts.next(), parts.next()) {
            (Some(m), Some(p)) => (m.to_string(), p.to_string()),
            _ => return,
        };
        let mut headers = Vec::new();
        loop {
            let mut h = String::new();
            if reader.read_line(&mut h).unwrap_or(0) == 0 {
                return;
            }
            let h = h.trim_end();
            if h.is_empty() {
                break;
            }
            if let Some((n, v)) = h.split_once(':') {
                headers.push((n.trim().to_ascii_lowercase(), v.trim().to_string()));
            }
        }
        let header = |name: &str| {
            headers
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, v)| v.clone())
        };
        let body = if header("transfer-encoding").is_some_and(|t| t.eq_ignore_ascii_case("chunked"))
        {
            match chunked(&mut reader) {
                Some(b) => b,
                None => return,
            }
        } else {
            let len: usize = header("content-length")
                .and_then(|l| l.parse().ok())
                .unwrap_or(0);
            let mut b = vec![0; len];
            if reader.read_exact(&mut b).is_err() {
                return;
            }
            b
        };
        let close = header("connection").is_some_and(|c| c.eq_ignore_ascii_case("close"));
        let req = Request {
            method,
            path,
            headers,
            body: String::from_utf8_lossy(&body).into_owned(),
        };
        let response = answer(&state, &req);
        let mut out = format!(
            "HTTP/1.1 {} X\r\nContent-Length: {}\r\n",
            response.status,
            response.body.len()
        );
        for (n, v) in &response.headers {
            out.push_str(&format!("{n}: {v}\r\n"));
        }
        out.push_str("\r\n");
        out.push_str(&response.body);
        if writer.write_all(out.as_bytes()).is_err() || writer.flush().is_err() || close {
            return;
        }
    }
}

fn chunked(reader: &mut impl BufRead) -> Option<Vec<u8>> {
    let mut body = Vec::new();
    loop {
        let mut size = String::new();
        reader.read_line(&mut size).ok()?;
        let size = usize::from_str_radix(size.trim().split(';').next()?, 16).ok()?;
        let mut chunk = vec![0; size + 2];
        reader.read_exact(&mut chunk).ok()?;
        if size == 0 {
            return Some(body);
        }
        body.extend_from_slice(&chunk[..size]);
    }
}
