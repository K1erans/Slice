//! Just enough of the app's `remote` and `local` modules for the real `script.rs` and
//! `ssh.rs` to compile unchanged.
#![allow(dead_code)]

#[path = "../../../../../src/remote/script.rs"]
pub mod script;
#[path = "../../../../../src/remote/ssh.rs"]
pub mod ssh;

use std::ffi::OsString;

pub struct Transport {
    pub program: OsString,
    pub leading: Vec<OsString>,
}

#[derive(Clone, Debug)]
pub struct Host(pub String);

impl Host {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}
