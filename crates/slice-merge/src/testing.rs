//! Test helpers shared by every module's tests: the fake GitHub, a throwaway RSA key and a config that points at
//! both.

#[path = "testing/fake_github.rs"]
pub mod fake_github;

pub use fake_github::{FakeGithub, Request, Response};

use crate::config::Config;
use std::path::Path;
use std::sync::OnceLock;

/// A 2048-bit RSA key in PKCS#1 PEM (what GitHub hands out), made once per test process with `openssl`.
pub fn test_key() -> &'static str {
    static KEY: OnceLock<String> = OnceLock::new();
    KEY.get_or_init(|| {
        let out = std::process::Command::new("openssl")
            .args(["genrsa", "-traditional", "2048"])
            .output()
            .expect("openssl makes the test key");
        assert!(out.status.success(), "openssl genrsa failed");
        String::from_utf8(out.stdout).expect("PEM is text")
    })
}

/// Writes `contents` to `dir/name` with mode 0600 and returns the path.
pub fn private_file(dir: &Path, name: &str, contents: &str) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join(name);
    std::fs::write(&path, contents).expect("write test file");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).expect("chmod 600");
    path
}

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
