//! Shim for `crate::remote`: only what the real `connection.rs`, `ssh.rs` and `script.rs`
//! name from their parent. The three files below are the product's own, included unchanged.
use std::ffi::OsString;
use std::sync::{Mutex, MutexGuard};

#[path = "../../../../../src/remote/connection.rs"]
pub mod connection;
#[path = "../../../../../src/remote/script.rs"]
pub mod script;
#[path = "../../../../../src/remote/ssh.rs"]
pub mod ssh;

/// `Host` without its parser: the connection only reads `as_str`.
#[derive(Clone, Debug)]
pub struct Host(pub String);

impl Host {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The two fields `ssh::spawn` reads.
#[derive(Clone, Debug)]
pub struct Transport {
    pub program: OsString,
    pub leading: Vec<OsString>,
}

pub fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}
