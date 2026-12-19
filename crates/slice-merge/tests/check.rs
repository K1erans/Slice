//! `slice-merge check` as a process, against the fake GitHub: it lists what the App can see, and a bad key fails
//! with a message that holds no key text.

#[path = "../src/testing/fake_github.rs"]
mod fake_github;

use fake_github::{FakeGithub, Response};
use serde_json::json;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Output};

fn new_key() -> String {
    let out = Command::new("openssl")
        .args(["genrsa", "-traditional", "2048"])
        .output()
        .expect("openssl makes the test key");
    assert!(out.status.success(), "openssl genrsa failed");
    String::from_utf8(out.stdout).expect("PEM is text")
}

/// Writes the key (with `mode`) and a config pointing at `api_url` into `dir`, then runs `check`.
fn run_check(dir: &Path, key: &str, mode: u32, api_url: &str) -> Output {
    let key_path = dir.join("app.pem");
    std::fs::write(&key_path, key).unwrap();
    std::fs::set_permissions(&key_path, std::fs::Permissions::from_mode(mode)).unwrap();
    let config = dir.join("config.json");
    let body = json!({
        "app_id": 99,
        "key_path": key_path,
        "state_dir": dir.join("state"),
        "api_url": api_url,
    });
    std::fs::write(&config, body.to_string()).unwrap();
    Command::new(env!("CARGO_BIN_EXE_slice-merge"))
        .arg("--config")
        .arg(&config)
        .arg("check")
        .output()
        .expect("run slice-merge")
}

fn fake() -> FakeGithub {
    let fake = FakeGithub::start();
    fake.route("GET", "/app", 200, json!({"slug": "slice-merge-test"}));
    fake.route(
        "GET",
        "/app/installations?per_page=100",
        200,
        json!([{"id": 5, "account": {"login": "acme"}}]),
    );
    fake.route(
        "POST",
        "/app/installations/5/access_tokens",
        201,
        json!({"token": "ghs_secret", "expires_at": "2099-01-01T00:00:00Z"}),
    );
    fake.route_with("GET", "/installation/repositories", |req| {
        assert_eq!(req.header("authorization"), Some("token ghs_secret"));
        Response::json(
            200,
            json!({"repositories": [{"full_name": "acme/api"}, {"full_name": "acme/web"}]}),
        )
    });
    fake
}

fn key_lines(pem: &str) -> Vec<&str> {
    pem.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with("-----"))
        .collect()
}

fn assert_no_secrets(out: &Output, key: &str) {
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    for line in key_lines(key) {
        assert!(!text.contains(line), "output leaks key text: {text}");
    }
    assert!(!text.contains("ghs_secret"), "output leaks a token: {text}");
}

#[test]
fn check_lists_the_installations_and_their_repositories() {
    let fake = fake();
    let dir = tempfile::tempdir().unwrap();
    let key = new_key();
    let out = run_check(dir.path(), &key, 0o600, &fake.url);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "{stdout}{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        stdout,
        "App: slice-merge-test\nInstallation 5 on acme:\n  acme/api\n  acme/web\n"
    );
    assert_no_secrets(&out, &key);
    let jwt = fake.requests_to("GET", "/app")[0]
        .header("authorization")
        .unwrap()
        .to_string();
    assert!(jwt.starts_with("Bearer "));
    assert!(!String::from_utf8_lossy(&out.stderr).contains(&jwt[7..]));
}

#[test]
fn a_bad_key_exits_non_zero_with_a_message_and_no_key_text() {
    let fake = fake();
    let dir = tempfile::tempdir().unwrap();
    let garbage = "-----BEGIN RSA PRIVATE KEY-----\nR2FyYmFnZVNlY3JldEtleU1hdGVyaWFs\n-----END RSA PRIVATE KEY-----\n";
    let real = new_key();
    let cases = [
        (garbage.to_string(), 0o600, "isn't a valid RSA private key"),
        (real.clone(), 0o644, "chmod 600"),
        (
            "not a key at all\n".to_string(),
            0o600,
            "isn't a PEM private key",
        ),
    ];
    for (key, mode, expected) in cases {
        let out = run_check(dir.path(), &key, mode, &fake.url);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{expected}: exits non-zero");
        assert!(stderr.contains(expected), "{expected}: {stderr}");
        assert!(out.stdout.is_empty());
        assert_no_secrets(&out, &key);
    }
    assert!(
        fake.requests().is_empty(),
        "no request is sent with a bad key"
    );
}

#[test]
fn a_refused_jwt_exits_non_zero_and_says_what_to_check() {
    let fake = FakeGithub::start();
    fake.route(
        "GET",
        "/app",
        401,
        json!({"message": "Integration not found"}),
    );
    let dir = tempfile::tempdir().unwrap();
    let key = new_key();
    let out = run_check(dir.path(), &key, 0o600, &fake.url);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success());
    assert!(stderr.contains("refused the App's sign-in"), "{stderr}");
    assert!(stderr.contains("app_id 99"), "{stderr}");
    let requests = fake.requests();
    let jwt = &requests[0].header("authorization").unwrap()[7..];
    assert!(!stderr.contains(jwt));
    assert_no_secrets(&out, &key);
}
