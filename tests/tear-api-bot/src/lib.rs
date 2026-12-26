//! Shared HTTP vendor server fixture for API Bot Tear models.

use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::thread;

type RouteMap = Arc<Mutex<HashMap<String, (u16, String, String)>>>;

/// Tiny local HTTP server with deterministic `ETag` + `304 Not Modified` support for Tear tests.
pub struct VendorServer {
    pub base_url: String,
    routes: RouteMap,
}

impl VendorServer {
    pub fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let routes: RouteMap = Arc::new(Mutex::new(HashMap::new()));
        let routes_bg = routes.clone();
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut stream = stream;
                let mut buf = [0u8; 8192];
                let Ok(n) = stream.read(&mut buf) else {
                    continue;
                };
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/")
                    .to_string();
                let inm = req.lines().find_map(|l| {
                    let (k, v) = l.split_once(':')?;
                    k.eq_ignore_ascii_case("if-none-match")
                        .then(|| v.trim().to_string())
                });
                let (status, ct, body) = routes_bg
                    .lock()
                    .unwrap()
                    .get(&path)
                    .cloned()
                    .unwrap_or_else(|| (404, "text/plain".into(), "not found".into()));
                let mut h = DefaultHasher::new();
                body.hash(&mut h);
                let etag = format!("\"{:016x}\"", h.finish());
                let resp = if status == 200 && inm.as_deref() == Some(etag.as_str()) {
                    "HTTP/1.1 304 Not Modified\r\nConnection: close\r\n\r\n".to_string()
                } else {
                    format!(
                        "HTTP/1.1 {status} OK\r\nContent-Type: {ct}\r\nETag: {etag}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                };
                let _ = stream.write_all(resp.as_bytes());
            }
        });
        Self {
            base_url: format!("http://{addr}"),
            routes,
        }
    }

    pub fn set(&self, path: &str, ct: &str, body: &str) {
        self.routes
            .lock()
            .unwrap()
            .insert(path.to_string(), (200, ct.to_string(), body.to_string()));
    }
}
