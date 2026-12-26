//! Test helpers shared by every module's tests: the fake GitHub, a throwaway RSA key and a config that points at
//! both.

pub use slice_app_kit::testing::{FakeGithub, Request, Response, private_file, test_key};

use crate::config::Config;
use std::path::Path;

/// A config for App 1 with [`test_key`] in `dir`, talking to `api_url`, with its state folder in `dir/state`.
pub fn config(dir: &Path, api_url: &str) -> Config {
    Config {
        app_id: 1,
        key_path: private_file(dir, "app.pem", test_key()),
        state_dir: dir.join("state"),
        interval_secs: 30,
        api_url: api_url.to_string(),
        jev_key_path: None,
        jev_url: crate::config::JEV_URL.to_string(),
        webhook: None,
    }
}
