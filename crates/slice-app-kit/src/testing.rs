//! Test helpers shared by Slice's self-hosted App crates: the local fake GitHub server, a throwaway RSA key and a
//! private-file helper.

#[path = "testing/fake_github.rs"]
pub mod fake_github;

pub use fake_github::{FakeGithub, Request, Response};

use std::path::{Path, PathBuf};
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
pub fn private_file(dir: &Path, name: &str, contents: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join(name);
    std::fs::write(&path, contents).expect("write test file");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).expect("chmod 600");
    path
}
