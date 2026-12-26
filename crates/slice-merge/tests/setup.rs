//! `slice-merge setup`, run as a process of the built binary with a temp HOME, temp XDG folders, fake service tools
//! (`SLICE_MERGE_TOOLS`) and a fake GitHub (`SLICE_MERGE_API_URL`). The test plays the browser: it reads the printed
//! URL, fetches the form page and sends GitHub's redirect.

#![cfg(unix)]

#[path = "../src/testing/fake_github.rs"]
mod fake_github;

use fake_github::FakeGithub;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

/// Stands in for the PEM key GitHub hands out: a test fails if any output shows it.
const KEY: &str =
    "-----BEGIN RSA PRIVATE KEY-----\nTESTKEYMATERIALxyz123\n-----END RSA PRIVATE KEY-----\n";
const SECRET: &str = "webhook-SECRET-value";
const CONVERSION: &str = "/app-manifests/abc/conversions";

const SYSTEMCTL: &str = r#"#!/bin/sh
d=$(dirname "$0")
echo "systemctl $*" >> "$d/calls"
case "$*" in
  *" show "*) printf 'ActiveState=active\nResult=success\n' ;;
  *" show-environment"*) if [ -e "$d/no-bus" ]; then echo "Failed to connect to bus: No medium found" >&2; exit 1; fi ;;
esac
exit 0
"#;

const LOGINCTL: &str = r#"#!/bin/sh
d=$(dirname "$0")
case "$1" in
  show-user) if [ -e "$d/lingering" ]; then echo Linger=yes; else echo Linger=no; fi ;;
  enable-linger) : > "$d/lingering" ;;
esac
exit 0
"#;

const LAUNCHCTL: &str = r#"#!/bin/sh
d=$(dirname "$0")
echo "launchctl $*" >> "$d/calls"
case "$1" in
  print)
    case "$2" in
      gui/*/*) printf '\tstate = running\n\tpid = 42\n' ;;
      gui/*) if [ -e "$d/no-bus" ]; then echo "Failed to connect to bus: No medium found" >&2; exit 1; fi ;;
    esac
    ;;
esac
exit 0
"#;

/// GitHub's answer to the manifest conversion.
fn created() -> Value {
    json!({
        "id": 77,
        "slug": "slice-merge-o",
        "name": "Slice merge (o)",
        "owner": {"login": "o"},
        "html_url": "https://github.com/apps/slice-merge-o",
        "pem": KEY,
        "webhook_secret": SECRET,
        "client_id": "Iv1.x",
        "client_secret": "client-SECRET"
    })
}

/// One `slice-merge setup` process on a temp server, killed when dropped.
struct Setup {
    dir: tempfile::TempDir,
    child: Child,
    lines: mpsc::Receiver<String>,
    stdout: Vec<String>,
    port: u16,
}

impl Setup {
    /// Starts `setup --port 0 --owner o` against `api_url` and waits for the URL it prints.
    fn start(api_url: &str) -> Setup {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let tools = dir.path().join("tools");
        std::fs::create_dir_all(&home).unwrap();
        write_tools(&tools);
        let mut child = setup_command(dir.path(), api_url)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let lines = read_lines(child.stdout.take().unwrap());
        let mut setup = Setup {
            dir,
            child,
            lines,
            stdout: Vec::new(),
            port: 0,
        };
        let url = loop {
            let line = setup
                .lines
                .recv_timeout(Duration::from_secs(60))
                .expect("setup prints the URL to open");
            setup.stdout.push(line.clone());
            if let Some(at) = line.find("http://127.0.0.1:") {
                break line[at..].split_whitespace().next().unwrap().to_string();
            }
        };
        setup.port = url["http://127.0.0.1:".len()..]
            .trim_end_matches('/')
            .parse()
            .unwrap();
        assert_eq!(url, format!("http://127.0.0.1:{}/", setup.port));
        setup
    }

    fn app_dir(&self) -> PathBuf {
        self.dir
            .path()
            .join("xdg-config/slice-merge/apps/slice-merge-o")
    }

    /// The body of `GET path` on the setup's listener.
    fn get(&self, path: &str) -> String {
        let mut stream = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(30)))
            .unwrap();
        write!(
            stream,
            "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n",
            self.port
        )
        .unwrap();
        let mut reply = String::new();
        stream.read_to_string(&mut reply).unwrap();
        reply
    }

    /// The state the form page sends GitHub, read from the page.
    fn state(&self) -> String {
        let page = self.get("/");
        assert!(page.starts_with("HTTP/1.1 200"), "{page}");
        assert!(page.contains("/settings/apps/new?state="), "{page}");
        assert!(page.contains("name=\"manifest\""), "{page}");
        assert!(page.contains("Slice merge (o)"), "{page}");
        let at = page.find("?state=").unwrap() + "?state=".len();
        page[at..]
            .chars()
            .take_while(char::is_ascii_alphanumeric)
            .collect()
    }

    /// Waits for the process to end: whether it succeeded, all its stdout and its stderr. Neither holds a secret.
    fn finish(&mut self) -> (bool, String, String) {
        let deadline = std::time::Instant::now() + Duration::from_secs(60);
        let status = loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                break status;
            }
            assert!(std::time::Instant::now() < deadline, "setup didn't finish");
            std::thread::sleep(Duration::from_millis(50));
        };
        while let Ok(line) = self.lines.recv_timeout(Duration::from_secs(10)) {
            self.stdout.push(line);
        }
        let mut stderr = String::new();
        self.child
            .stderr
            .take()
            .unwrap()
            .read_to_string(&mut stderr)
            .unwrap();
        let stdout = self.stdout.join("\n");
        for text in [&stdout, &stderr] {
            assert!(
                !text.contains("TESTKEYMATERIAL")
                    && !text.contains("BEGIN RSA")
                    && !text.contains(SECRET)
                    && !text.contains("client-SECRET"),
                "setup printed key material: {text}"
            );
        }
        (status.success(), stdout, stderr)
    }
}

impl Drop for Setup {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Writes the fake `systemctl`, `loginctl` and `launchctl` into a new `tools` folder.
fn write_tools(tools: &Path) {
    std::fs::create_dir(tools).unwrap();
    for (name, script) in [
        ("systemctl", SYSTEMCTL),
        ("loginctl", LOGINCTL),
        ("launchctl", LAUNCHCTL),
    ] {
        let path = tools.join(name);
        // Written by a child, not this process: a concurrent test's fork could hold our write handle open
        // and make running the script fail with ETXTBSY.
        let mut writer = Command::new("/bin/sh")
            .args(["-c", "cat > \"$1\" && chmod 755 \"$1\"", "sh"])
            .arg(&path)
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        writer
            .stdin
            .take()
            .unwrap()
            .write_all(script.as_bytes())
            .unwrap();
        assert!(writer.wait().unwrap().success());
    }
}

/// `setup --port 0 --owner o` on the temp server in `dir` (its `home`, XDG folders and `tools`) against `api_url`.
fn setup_command(dir: &Path, api_url: &str) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_slice-merge"));
    command
        .args(["setup", "--port", "0", "--owner", "o"])
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", dir.join("home"))
        .env("USER", "tester")
        .env("XDG_CONFIG_HOME", dir.join("xdg-config"))
        .env("XDG_STATE_HOME", dir.join("xdg-state"))
        .env("SLICE_MERGE_TOOLS", dir.join("tools"))
        .env("SLICE_MERGE_API_URL", api_url)
        .stdin(Stdio::null());
    command
}

fn read_lines(stdout: ChildStdout) -> mpsc::Receiver<String> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            let Ok(line) = line else { break };
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    rx
}

fn mode(path: &Path) -> u32 {
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[test]
fn setup_creates_the_app_from_githubs_redirect_and_installs_it() {
    let gh = FakeGithub::start();
    gh.route("POST", CONVERSION, 201, created());
    let mut s = Setup::start(&gh.url);
    let tunnel = format!("ssh -L {0}:127.0.0.1:{0} tester@", s.port);
    let state = s.state();
    let done = s.get(&format!("/done?code=abc&state={state}"));
    assert!(done.starts_with("HTTP/1.1 200"), "{done}");
    let app_dir = s.app_dir();
    let (ok, stdout, stderr) = s.finish();
    assert!(ok, "{stderr}");
    assert_eq!(gh.requests_to("POST", CONVERSION).len(), 1);
    assert!(stdout.contains(&tunnel), "{stdout}");
    assert!(stdout.contains("Merge App: running on"), "{stdout}");
    assert!(
        stdout.contains("https://github.com/apps/slice-merge-o/installations/new"),
        "{stdout}"
    );
    let config: Value =
        serde_json::from_str(&std::fs::read_to_string(app_dir.join("config.json")).unwrap())
            .unwrap();
    assert_eq!(config["app_id"], 77);
    assert_eq!(
        std::fs::read_to_string(app_dir.join("app.pem")).unwrap(),
        KEY
    );
    assert_eq!(mode(&app_dir.join("app.pem")), 0o600);
}

#[test]
fn a_wrong_state_is_waited_past() {
    let gh = FakeGithub::start();
    gh.route("POST", CONVERSION, 201, created());
    let mut s = Setup::start(&gh.url);
    let state = s.state();
    let wrong = s.get("/done?code=abc&state=0123456789abcdef0123456789abcdef");
    assert!(wrong.starts_with("HTTP/1.1 400"), "{wrong}");
    assert!(gh.requests_to("POST", CONVERSION).is_empty());
    assert!(!s.app_dir().exists());
    s.get(&format!("/done?code=abc&state={state}"));
    let (ok, _, stderr) = s.finish();
    assert!(ok, "{stderr}");
    assert_eq!(gh.requests_to("POST", CONVERSION).len(), 1);
}

#[test]
fn githubs_error_stops_the_setup_and_installs_nothing() {
    let gh = FakeGithub::start();
    let mut s = Setup::start(&gh.url);
    let state = s.state();
    s.get(&format!("/done?error=access_denied&state={state}"));
    let app_dir = s.app_dir();
    let (ok, _, stderr) = s.finish();
    assert!(!ok);
    assert!(stderr.contains("GitHub stopped the setup"), "{stderr}");
    assert!(gh.requests().is_empty());
    assert!(!app_dir.exists());
}

#[test]
fn a_code_github_refuses_says_to_run_setup_again() {
    let gh = FakeGithub::start();
    gh.route("POST", CONVERSION, 422, json!({"message": "Not Found"}));
    let mut s = Setup::start(&gh.url);
    let state = s.state();
    s.get(&format!("/done?code=abc&state={state}"));
    let app_dir = s.app_dir();
    let (ok, _, stderr) = s.finish();
    assert!(!ok);
    assert!(
        stderr.contains("GitHub didn't accept the setup code")
            && stderr.contains("slice-merge setup again"),
        "{stderr}"
    );
    assert!(!app_dir.exists());
}

#[test]
fn a_failed_conversion_says_why_and_installs_nothing() {
    let gh = FakeGithub::start();
    gh.route(
        "POST",
        CONVERSION,
        500,
        json!({"message": "Validation Failed"}),
    );
    let mut s = Setup::start(&gh.url);
    let state = s.state();
    s.get(&format!("/done?code=abc&state={state}"));
    let app_dir = s.app_dir();
    let (ok, _, stderr) = s.finish();
    assert!(!ok);
    assert!(stderr.contains("500"), "{stderr}");
    assert!(stderr.contains("Validation Failed"), "{stderr}");
    assert!(!app_dir.exists());
}

#[test]
fn an_api_url_off_this_machine_must_be_https() {
    let out = Command::new(env!("CARGO_BIN_EXE_slice-merge"))
        .args(["setup", "--owner", "o"])
        .env_clear()
        .env("HOME", "/nonexistent")
        .env("SLICE_MERGE_API_URL", "http://example.com")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(out.stdout.is_empty());
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains("SLICE_MERGE_API_URL"), "{stderr}");
}

/// Setup checks the server before GitHub's page opens, as Slice's install does: a service manager that doesn't
/// answer stops it before the callback is bound, so no code is spent on a server that can't run the App.
#[test]
fn a_server_without_a_service_manager_stops_setup_before_github() {
    let gh = FakeGithub::start();
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("home")).unwrap();
    write_tools(&dir.path().join("tools"));
    std::fs::write(dir.path().join("tools/no-bus"), "").unwrap();
    let mut child = setup_command(dir.path(), &gh.url)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // A setup that went on to wait for GitHub would wait an hour.
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    while child.try_wait().unwrap().is_none() {
        if std::time::Instant::now() > deadline {
            let _ = child.kill();
            panic!("setup went on to wait for GitHub");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let out = child.wait_with_output().unwrap();
    assert!(!out.status.success());
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(!stdout.contains("http://127.0.0.1:"), "{stdout}");
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains("Failed to connect to bus"), "{stderr}");
}
