//! A client for the real `slice-server --stdio` over pipes, shared by the rp-* models. It
//! routes replies by id so several requests can be in flight on one connection.
use slice_core::protocol::{self, Request, Response};
use std::collections::HashMap;
use std::io::{BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

type Pending = Arc<Mutex<HashMap<u64, Sender<Response>>>>;

pub struct Server {
    child: Child,
    stdin: Mutex<Option<ChildStdin>>,
    next: AtomicU64,
    pending: Pending,
    reader: Option<std::thread::JoinHandle<()>>,
}

pub fn exe() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/debug/slice-server")
}

impl Server {
    pub fn start(cwd: &Path, env: &[(String, String)]) -> Result<Server, String> {
        let mut child = Command::new(exe())
            .arg("--stdio")
            .current_dir(cwd)
            .env_clear()
            .envs(env.iter().map(|(k, v)| (k, v)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("start server: {e}"))?;
        let stdin = child.stdin.take().unwrap();
        let mut out = BufReader::new(child.stdout.take().unwrap());
        protocol::skip_to_marker(&mut out).map_err(|e| format!("marker: {e}"))?;
        let pending: Pending = Arc::default();
        let map = pending.clone();
        let reader = std::thread::spawn(move || {
            while let Ok(Some(env)) = protocol::receive::<Response>(&mut out) {
                if let Some(tx) = map.lock().unwrap().get(&env.id) {
                    let _ = tx.send(env.body);
                }
            }
        });
        let server = Server {
            child,
            stdin: Mutex::new(Some(stdin)),
            next: AtomicU64::new(1),
            pending,
            reader: Some(reader),
        };
        match server.call(&Request::Hello { version: protocol::VERSION })? {
            Response::Hello { .. } => Ok(server),
            other => Err(format!("hello answered {other:?}")),
        }
    }

    /// Sends `request` and waits for its (last) reply; `Err` when nothing arrives in time.
    pub fn call(&self, request: &Request) -> Result<Response, String> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = channel();
        self.pending.lock().unwrap().insert(id, tx);
        let bytes = protocol::encode(id, request).map_err(|e| format!("encode: {e}"))?;
        {
            let mut guard = self.stdin.lock().unwrap();
            let stdin = guard.as_mut().ok_or("server closed")?;
            protocol::write_frame(stdin, &bytes).map_err(|e| format!("write: {e}"))?;
            stdin.flush().map_err(|e| format!("flush: {e}"))?;
        }
        let r = rx.recv_timeout(Duration::from_secs(6));
        self.pending.lock().unwrap().remove(&id);
        r.map_err(|_| "no reply within 6 s".to_string())
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stdin.lock().unwrap().take();
        for _ in 0..200 {
            if matches!(self.child.try_wait(), Ok(Some(_))) {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(r) = self.reader.take() {
            let _ = r.join();
        }
    }
}
