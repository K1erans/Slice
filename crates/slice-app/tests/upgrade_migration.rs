//! Cross-family upgrade, legacy standalone unit migration, and rollback tests for the unified `slice-app` binary.

#![cfg(unix)]

use serde_json::{Value, json};
use slice_app_kit::testing::FakeGithub;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::Duration;

const KEY: &str =
    "-----BEGIN RSA PRIVATE KEY-----\nTESTKEYMATERIALxyz123\n-----END RSA PRIVATE KEY-----\n";
const UNIFIED_BIN: &str = slice_core::merge_app::BIN;
const LEGACY_MERGE_BIN: &str = slice_core::merge_app::LEGACY_MERGE_BIN;

const SYSTEMCTL: &str = r#"#!/bin/sh
d=$(dirname "$0")
echo "systemctl $*" >> "$d/calls"
case "$*" in
  *" daemon-reload"*)
    if [ -e "$d/fail-next-daemon-reload" ]; then
      rm -f "$d/fail-next-daemon-reload"
      echo "Reload failed: bus disconnected" >&2
      exit 1
    elif [ -e "$d/arm-fail-second-daemon-reload" ]; then
      rm -f "$d/arm-fail-second-daemon-reload"
      : > "$d/fail-next-daemon-reload"
    fi
    ;;
  *" show "*) if [ -e "$d/show-$3" ]; then cat "$d/show-$3"; else printf 'ActiveState=active\nResult=success\n'; fi ;;
  *" restart "*)
    [ ! -e "$d/after-restart-$3" ] || mv "$d/after-restart-$3" "$d/show-$3"
    if [ -e "$d/corrupt-unit-$3" ]; then
      target=$(cat "$d/corrupt-unit-$3")
      rm -f "$d/corrupt-unit-$3" "$target"
      mkdir -p "$target"
    fi
    ;;
  *" try-restart "*) [ ! -e "$d/after-restart-$3" ] || mv "$d/after-restart-$3" "$d/show-$3" ;;
  *" show-environment"*) ;;
esac
exit 0
"#;

const LOGINCTL: &str = r#"#!/bin/sh
d=$(dirname "$0")
echo "loginctl $*" >> "$d/calls"
case "$1" in
  show-user) echo Linger=yes ;;
esac
exit 0
"#;

const LAUNCHCTL: &str = r#"#!/bin/sh
d=$(dirname "$0")
echo "launchctl $*" >> "$d/calls"
case "$1" in
  print)
    case "$2" in
      gui/*/dev.slice.*)
        label=${2##*/}
        if [ -e "$d/show-launch-$label" ]; then
          cat "$d/show-launch-$label"
        else
          printf '\tstate = running\n\tpid = 42\n'
        fi
        ;;
    esac
    ;;
  bootstrap)
    label=$(basename "$3" .plist)
    [ ! -e "$d/after-restart-launch-$label" ] || mv "$d/after-restart-launch-$label" "$d/show-launch-$label"
    if [ -e "$d/corrupt-unit-$label" ]; then
      target=$(cat "$d/corrupt-unit-$label")
      rm -f "$d/corrupt-unit-$label" "$target"
      mkdir -p "$target"
    fi
    ;;
esac
exit 0
"#;

struct Server {
    dir: tempfile::TempDir,
    home: PathBuf,
    github: FakeGithub,
}

impl Server {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let tools = dir.path().join("tools");
        std::fs::create_dir(&tools).unwrap();
        for (name, body) in [
            ("systemctl", SYSTEMCTL),
            ("loginctl", LOGINCTL),
            ("launchctl", LAUNCHCTL),
        ] {
            write_script(&tools.join(name), body);
        }
        Self {
            dir,
            home,
            github: FakeGithub::start(),
        }
    }

    fn tools(&self) -> PathBuf {
        self.dir.path().join("tools")
    }

    fn calls(&self) -> Vec<String> {
        std::fs::read_to_string(self.tools().join("calls"))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }

    fn clear_calls(&self) {
        let _ = std::fs::remove_file(self.tools().join("calls"));
    }

    fn unit_path(&self, family: &str, app: &str) -> PathBuf {
        if cfg!(target_os = "macos") {
            self.home
                .join(format!("Library/LaunchAgents/dev.slice.{family}.{app}.plist"))
        } else {
            self.home
                .join(format!(".config/systemd/user/slice-{family}-{app}.service"))
        }
    }

    fn mark_fail_after_restart(&self, family: &str, app: &str) {
        if cfg!(target_os = "macos") {
            let label = format!("dev.slice.{family}.{app}");
            std::fs::write(
                self.tools().join(format!("after-restart-launch-{label}")),
                "\tstate = not running\n\tlast exit code = 1\n",
            )
            .unwrap();
        } else {
            let unit = format!("slice-{family}-{app}.service");
            std::fs::write(
                self.tools().join(format!("after-restart-{unit}")),
                "ActiveState=activating\nResult=exit-code\n",
            )
            .unwrap();
        }
    }

    fn run_exe(&self, exe: &Path, subcmd: &str, args: &[&str], stdin: &str) -> Output {
        let mut cmd = Command::new(exe);
        cmd.arg(subcmd)
            .args(args)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", &self.home)
            .env("USER", "tester")
            .env("SLICE_APP_TOOLS", self.tools())
            .env("SLICE_APP_WATCH_SECS", "0")
            .env("SLICE_MERGE_API_URL", &self.github.url)
            .env("SLICE_API_API_URL", &self.github.url)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut tries = 0;
        let mut child = loop {
            match cmd.spawn() {
                Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy && tries < 50 => {
                    tries += 1;
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
                res => break res.unwrap(),
            }
        };
        let mut input = child.stdin.take().unwrap();
        let _ = input.write_all(stdin.as_bytes());
        drop(input);
        child.wait_with_output().unwrap()
    }

    fn stage(&self, id: &str) -> PathBuf {
        let upload = self
            .home
            .join(slice_core::merge_app::STAGING)
            .join(id)
            .join("slice-app");
        std::fs::create_dir_all(upload.parent().unwrap()).unwrap();
        std::fs::copy(env!("CARGO_BIN_EXE_slice-app"), &upload).unwrap();
        upload
    }

    fn install(&self, subcmd: &str, app: &str, id: u64) -> Value {
        let code = format!("code-{subcmd}-{app}-{id}");
        self.github.route(
            "POST",
            &format!("/app-manifests/{code}/conversions"),
            201,
            json!({
                "id": id,
                "slug": app,
                "owner": {"login": "octo"},
                "html_url": format!("https://github.com/apps/{app}"),
                "pem": KEY,
                "webhook_secret": "whsec-test",
            }),
        );
        let grant = json!({"code": code, "owner": "octo"}).to_string();
        let out = self.run_exe(
            Path::new(env!("CARGO_BIN_EXE_slice-app")),
            subcmd,
            &["install"],
            &grant,
        );
        assert!(
            out.status.success(),
            "install {subcmd}/{app} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).unwrap()
    }

    /// Seeds a pre-migration standalone `slice-merge` App (no `slice-app` binary yet).
    fn seed_legacy_merge(&self, app: &str, id: u64) -> Vec<u8> {
        let legacy_bin = self.home.join(LEGACY_MERGE_BIN);
        std::fs::create_dir_all(legacy_bin.parent().unwrap()).unwrap();
        std::fs::write(&legacy_bin, b"legacy slice-merge binary").unwrap();
        std::fs::set_permissions(&legacy_bin, std::fs::Permissions::from_mode(0o700)).unwrap();

        let app_dir = self.home.join(format!(".config/slice-merge/apps/{app}"));
        let state_dir = self
            .home
            .join(format!(".local/state/slice-merge/apps/{app}"));
        std::fs::create_dir_all(&app_dir).unwrap();
        std::fs::create_dir_all(&state_dir).unwrap();
        std::fs::set_permissions(&app_dir, std::fs::Permissions::from_mode(0o700)).unwrap();

        let key_path = app_dir.join("app.pem");
        std::fs::write(&key_path, KEY).unwrap();
        std::fs::set_permissions(&key_path, std::fs::Permissions::from_mode(0o600)).unwrap();

        let config_path = app_dir.join("config.json");
        std::fs::write(
            &config_path,
            json!({
                "app_id": id,
                "key_path": key_path,
                "state_dir": state_dir,
            })
            .to_string(),
        )
        .unwrap();

        let unit_path = self.unit_path("merge", app);
        std::fs::create_dir_all(unit_path.parent().unwrap()).unwrap();
        let legacy_unit = if cfg!(target_os = "macos") {
            format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict>\
                 <key>Label</key><string>dev.slice.merge.{app}</string>\
                 <key>ProgramArguments</key><array>\
                 <string>{}</string><string>--config</string><string>{}</string><string>run</string>\
                 </array></dict></plist>\n",
                legacy_bin.display(),
                config_path.display()
            )
        } else {
            format!(
                "[Unit]\nDescription=Slice merge App {app}\n\n[Service]\n\
                 ExecStart=\"{}\" --config \"{}\" run\nRestart=always\nRestartSec=10\n\n\
                 [Install]\nWantedBy=default.target\n",
                legacy_bin.display(),
                config_path.display()
            )
        };
        std::fs::write(&unit_path, &legacy_unit).unwrap();
        legacy_unit.into_bytes()
    }
}

fn write_script(path: &Path, body: &str) {
    let mut sh = Command::new("/bin/sh")
        .args(["-c", "cat > \"$1\" && chmod 700 \"$1\"", "sh"])
        .arg(path)
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    sh.stdin.take().unwrap().write_all(body.as_bytes()).unwrap();
    assert!(sh.wait().unwrap().success());
}

#[test]
fn merge_and_api_share_one_binary_and_one_upgrade_restarts_both() {
    let s = Server::new();
    let merge_st = s.install("merge", "merge-a", 1);
    let api_st = s.install("api", "api-a", 2);
    assert_eq!(merge_st["app"], "merge-a");
    assert_eq!(api_st["app"], "api-a");

    let merge_unit = std::fs::read_to_string(s.unit_path("merge", "merge-a")).unwrap();
    let api_unit = std::fs::read_to_string(s.unit_path("api", "api-a")).unwrap();
    assert!(merge_unit.contains("slice/app/slice-app"), "{merge_unit}");
    assert!(merge_unit.contains("merge"), "{merge_unit}");
    assert!(api_unit.contains("slice/app/slice-app"), "{api_unit}");
    assert!(api_unit.contains("api"), "{api_unit}");

    // Simulate an older binary on disk, then upgrade via `merge` and verify `api-a` restarts too.
    std::fs::write(s.home.join(UNIFIED_BIN), b"old unified build").unwrap();
    let upload = s.stage(&"11".repeat(32));
    s.clear_calls();
    let out = s.run_exe(&upload, "merge", &["--app", "merge-a", "upgrade"], "");
    assert!(
        out.status.success(),
        "upgrade failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let calls = s.calls();
    if cfg!(target_os = "macos") {
        assert!(calls.iter().any(|c| c.contains("dev.slice.merge.merge-a.plist")));
        assert!(calls.iter().any(|c| c.contains("dev.slice.api.api-a.plist")));
    } else {
        assert!(calls.iter().any(|c| c == "systemctl --user restart slice-merge-merge-a.service"));
        assert!(calls.iter().any(|c| c == "systemctl --user try-restart slice-api-api-a.service"));
    }
}

#[test]
fn upgrade_rolls_back_both_merge_and_api_when_api_fails_watch() {
    let s = Server::new();
    s.install("merge", "merge-a", 1);
    s.install("api", "api-a", 2);
    let old = b"previous good build".to_vec();
    std::fs::write(s.home.join(UNIFIED_BIN), &old).unwrap();

    // Upgrading via merge breaks api-a: both must roll back to the previous binary.
    s.mark_fail_after_restart("api", "api-a");
    let upload = s.stage(&"22".repeat(32));
    s.clear_calls();
    let out = s.run_exe(&upload, "merge", &["--app", "merge-a", "upgrade"], "");
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("api-a") && stderr.contains("previous build is back"),
        "{stderr}"
    );
    assert_eq!(std::fs::read(s.home.join(UNIFIED_BIN)).unwrap(), old);
    let calls = s.calls();
    if !cfg!(target_os = "macos") {
        // Both watched units are restarted after restoring slice-app.prev.
        assert!(calls.iter().filter(|c| *c == "systemctl --user restart slice-merge-merge-a.service").count() >= 2);
        assert!(calls.iter().any(|c| c == "systemctl --user restart slice-api-api-a.service"));
    }
}

#[test]
fn legacy_standalone_merge_unit_migrates_cleanly_on_upgrade() {
    let s = Server::new();
    let _legacy_bytes = s.seed_legacy_merge("legacy-m", 7);
    assert!(!s.home.join(UNIFIED_BIN).exists());

    let upload = s.stage(&"33".repeat(32));
    s.clear_calls();
    let out = s.run_exe(&upload, "merge", &["--app", "legacy-m", "upgrade"], "");
    assert!(
        out.status.success(),
        "migration failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        std::fs::read(s.home.join(UNIFIED_BIN)).unwrap(),
        std::fs::read(env!("CARGO_BIN_EXE_slice-app")).unwrap()
    );
    // Legacy binary is kept untouched on disk.
    assert_eq!(
        std::fs::read(s.home.join(LEGACY_MERGE_BIN)).unwrap(),
        b"legacy slice-merge binary"
    );
    let migrated = std::fs::read_to_string(s.unit_path("merge", "legacy-m")).unwrap();
    assert!(migrated.contains(UNIFIED_BIN), "{migrated}");
    assert!(!migrated.contains(LEGACY_MERGE_BIN), "{migrated}");
    if !cfg!(target_os = "macos") {
        let calls = s.calls();
        let reload = calls
            .iter()
            .position(|c| c == "systemctl --user daemon-reload")
            .expect("daemon-reload ran");
        let restart = calls
            .iter()
            .position(|c| c == "systemctl --user restart slice-merge-legacy-m.service")
            .expect("restart ran");
        assert!(reload < restart, "daemon-reload before restart: {calls:?}");
    }
}

#[test]
fn failed_first_time_migration_restores_legacy_unit_and_removes_slice_app() {
    let s = Server::new();
    let legacy_bytes = s.seed_legacy_merge("legacy-m", 7);
    s.mark_fail_after_restart("merge", "legacy-m");

    let upload = s.stage(&"44".repeat(32));
    let out = s.run_exe(&upload, "merge", &["--app", "legacy-m", "upgrade"], "");
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("legacy-m") && stderr.contains("previous build is back"),
        "{stderr}"
    );
    assert!(
        !s.home.join(UNIFIED_BIN).exists(),
        "first-time migration rollback removes newly installed slice-app"
    );
    assert_eq!(
        std::fs::read(s.unit_path("merge", "legacy-m")).unwrap(),
        legacy_bytes,
        "legacy unit file restored verbatim"
    );
    assert_eq!(
        std::fs::read(s.home.join(LEGACY_MERGE_BIN)).unwrap(),
        b"legacy slice-merge binary"
    );
}

#[test]
fn legacy_unit_still_migrates_and_rolls_back_when_slice_app_was_already_installed() {
    let s = Server::new();
    // Installing api-a puts slice-app on disk first, while legacy-m still has a standalone unit.
    s.install("api", "api-a", 2);
    let legacy_bytes = s.seed_legacy_merge("legacy-m", 7);
    s.mark_fail_after_restart("merge", "legacy-m");

    // Upgrade runs with identical slice-app bytes (`changed == false`), so migration alone must trigger watch+rollback.
    let upload = s.stage(&"55".repeat(32));
    let out = s.run_exe(&upload, "merge", &["--app", "legacy-m", "upgrade"], "");
    assert_eq!(out.status.code(), Some(1));
    assert!(
        s.home.join(UNIFIED_BIN).exists(),
        "pre-existing slice-app stays installed for api-a"
    );
    assert_eq!(
        std::fs::read(s.unit_path("merge", "legacy-m")).unwrap(),
        legacy_bytes,
        "legacy unit rolled back even when binary bytes didn't change"
    );
}

#[test]
fn legacy_app_status_reports_legacy_until_upgraded() {
    let s = Server::new();
    // Installing api-a puts the new `slice-app` binary on disk while `legacy-m` still runs a legacy unit.
    s.install("api", "api-a", 2);
    s.seed_legacy_merge("legacy-m", 7);

    let bin = s.home.join(UNIFIED_BIN);
    let out = s.run_exe(&bin, "merge", &["--app", "legacy-m", "status", "--json"], "");
    assert!(
        out.status.success(),
        "status failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let before: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(before["version"], "legacy");
    assert!(
        before.get("build").is_none(),
        "legacy unit must not report slice-app's build: {before}"
    );

    // Already-unified api-a reports the current version.
    let api_out = s.run_exe(&bin, "api", &["--app", "api-a", "status", "--json"], "");
    assert!(api_out.status.success());
    let api_st: Value = serde_json::from_slice(&api_out.stdout).unwrap();
    assert_eq!(api_st["version"], env!("CARGO_PKG_VERSION"));

    // Upgrading migrates `legacy-m` to `slice-app`; status now reports the current version.
    let upload = s.stage(&"66".repeat(32));
    let up = s.run_exe(&upload, "merge", &["--app", "legacy-m", "upgrade"], "");
    assert!(
        up.status.success(),
        "upgrade failed: {}",
        String::from_utf8_lossy(&up.stderr)
    );
    let up_st: Value = serde_json::from_slice(&up.stdout).unwrap();
    assert_eq!(up_st["version"], env!("CARGO_PKG_VERSION"));

    let after_out = s.run_exe(&bin, "merge", &["--app", "legacy-m", "status", "--json"], "");
    assert!(after_out.status.success());
    let after: Value = serde_json::from_slice(&after_out.stdout).unwrap();
    assert_eq!(after["version"], env!("CARGO_PKG_VERSION"));
}

#[test]
fn terminal_api_setup_restarts_running_merge_peers_when_binary_changes() {
    let s = Server::new();
    s.install("merge", "merge-a", 1);

    // Simulate an older shared binary already installed on the server.
    std::fs::write(s.home.join(UNIFIED_BIN), b"older unified binary").unwrap();
    s.github.route(
        "POST",
        "/app-manifests/setup-code/conversions",
        201,
        json!({
            "id": 99,
            "slug": "api-setup",
            "name": "Slice API Bot (octo)",
            "owner": {"login": "octo"},
            "html_url": "https://github.com/apps/api-setup",
            "pem": KEY,
            "webhook_secret": "whsec-test",
        }),
    );
    s.clear_calls();

    let mut child = Command::new(env!("CARGO_BIN_EXE_slice-app"))
        .args(["api", "setup", "--port", "0", "--owner", "octo"])
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", &s.home)
        .env("USER", "tester")
        .env("SLICE_APP_TOOLS", s.tools())
        .env("SLICE_APP_WATCH_SECS", "0")
        .env("SLICE_API_API_URL", &s.github.url)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut line = String::new();
    let port: u16 = loop {
        line.clear();
        let n = stdout.read_line(&mut line).unwrap();
        assert!(n > 0, "setup exited before printing callback URL");
        if let Some(at) = line.find("http://127.0.0.1:") {
            let url = line[at..].split_whitespace().next().unwrap();
            break url["http://127.0.0.1:".len()..]
                .trim_end_matches('/')
                .parse()
                .unwrap();
        }
    };

    let get = |path: &str| {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(30)))
            .unwrap();
        write!(
            stream,
            "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
        )
        .unwrap();
        let mut reply = String::new();
        stream.read_to_string(&mut reply).unwrap();
        reply
    };
    let page = get("/");
    let at = page.find("?state=").unwrap() + "?state=".len();
    let state: String = page[at..]
        .chars()
        .take_while(char::is_ascii_alphanumeric)
        .collect();
    let done = get(&format!("/done?code=setup-code&state={state}"));
    assert!(done.starts_with("HTTP/1.1 200"), "{done}");

    let mut rest = String::new();
    let _ = stdout.read_to_string(&mut rest);
    let mut stderr = String::new();
    child
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut stderr)
        .unwrap();
    let status = child.wait().unwrap();
    assert!(status.success(), "api setup failed: {stderr}");

    assert_eq!(
        std::fs::read(s.home.join(UNIFIED_BIN)).unwrap(),
        std::fs::read(env!("CARGO_BIN_EXE_slice-app")).unwrap()
    );
    let calls = s.calls();
    if cfg!(target_os = "macos") {
        assert!(
            calls.iter().any(|c| c.contains("dev.slice.api.api-setup.plist")),
            "{calls:?}"
        );
        assert!(
            calls.iter().any(|c| c.contains("dev.slice.merge.merge-a.plist")),
            "api setup must restart running merge peer when shared binary changes: {calls:?}"
        );
    } else {
        assert!(
            calls
                .iter()
                .any(|c| c == "systemctl --user restart slice-api-api-setup.service"),
            "{calls:?}"
        );
        assert!(
            calls
                .iter()
                .any(|c| c == "systemctl --user try-restart slice-merge-merge-a.service"),
            "api setup must restart running merge peer when shared binary changes: {calls:?}"
        );
    }
}

#[cfg(not(target_os = "macos"))]
#[test]
fn rollback_reports_daemon_reload_failure_and_restarts_only_non_migrated_apps() {
    let s = Server::new();
    s.install("api", "api-a", 2);
    let legacy_bytes = s.seed_legacy_merge("legacy-m", 7);
    let old = b"previous good build".to_vec();
    std::fs::write(s.home.join(UNIFIED_BIN), &old).unwrap();

    s.mark_fail_after_restart("merge", "legacy-m");
    std::fs::write(s.tools().join("arm-fail-second-daemon-reload"), "").unwrap();

    let upload = s.stage(&"77".repeat(32));
    s.clear_calls();
    let out = s.run_exe(&upload, "merge", &["--app", "legacy-m", "upgrade"], "");
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("couldn't be put back") && stderr.contains("Reload failed: bus disconnected"),
        "expected incomplete rollback error naming daemon-reload failure: {stderr}"
    );
    assert!(
        !stderr.contains("previous build is back"),
        "must not report complete rollback when daemon-reload failed: {stderr}"
    );
    assert_eq!(std::fs::read(s.home.join(UNIFIED_BIN)).unwrap(), old);
    assert_eq!(
        std::fs::read(s.unit_path("merge", "legacy-m")).unwrap(),
        legacy_bytes
    );

    let calls = s.calls();
    // Non-migrated unified App `api-a` is still restarted on the restored binary.
    assert!(
        calls
            .iter()
            .any(|c| c == "systemctl --user restart slice-api-api-a.service"),
        "non-migrated api-a must still be restarted during rollback: {calls:?}"
    );
    // Migrated `legacy-m` must NOT be restarted a second time because daemon-reload failed.
    let legacy_restarts = calls
        .iter()
        .filter(|c| *c == "systemctl --user restart slice-merge-legacy-m.service")
        .count();
    assert_eq!(
        legacy_restarts, 1,
        "migrated legacy-m must not be restarted after failed daemon-reload: {calls:?}"
    );
}

#[test]
fn partial_unit_restore_failure_still_restarts_unaffected_apps() {
    let s = Server::new();
    s.install("api", "api-a", 2);
    let _legacy1_bytes = s.seed_legacy_merge("legacy-m1", 7);
    let legacy2_bytes = s.seed_legacy_merge("legacy-m2", 8);
    let old = b"previous good build".to_vec();
    std::fs::write(s.home.join(UNIFIED_BIN), &old).unwrap();

    s.mark_fail_after_restart("merge", "legacy-m1");
    // Replace legacy-m1's unit file with a directory right after its upgrade restart so restore_file fails with EISDIR.
    let corrupt_marker = if cfg!(target_os = "macos") {
        s.tools().join("corrupt-unit-dev.slice.merge.legacy-m1")
    } else {
        s.tools()
            .join("corrupt-unit-slice-merge-legacy-m1.service")
    };
    std::fs::write(
        &corrupt_marker,
        s.unit_path("merge", "legacy-m1").to_string_lossy().as_bytes(),
    )
    .unwrap();

    let upload = s.stage(&"88".repeat(32));
    s.clear_calls();
    let out = s.run_exe(&upload, "merge", &["--app", "legacy-m1", "upgrade"], "");
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("couldn't be put back") && stderr.contains("Can't restore the service file"),
        "expected partial rollback error naming unit restore failure: {stderr}"
    );
    assert!(
        !stderr.contains("previous build is back"),
        "must not report complete rollback when unit restore failed: {stderr}"
    );

    // Binary and unaffected migrated unit are restored.
    assert_eq!(std::fs::read(s.home.join(UNIFIED_BIN)).unwrap(), old);
    assert_eq!(
        std::fs::read(s.unit_path("merge", "legacy-m2")).unwrap(),
        legacy2_bytes
    );

    let calls = s.calls();
    if cfg!(target_os = "macos") {
        assert!(
            calls.iter().any(|c| c.contains("dev.slice.api.api-a.plist")),
            "unaffected api-a must be restarted during rollback: {calls:?}"
        );
        let m2_restarts = calls
            .iter()
            .filter(|c| c.starts_with("launchctl bootstrap ") && c.contains("dev.slice.merge.legacy-m2.plist"))
            .count();
        assert_eq!(m2_restarts, 2, "restored legacy-m2 must be restarted during rollback: {calls:?}");
        let m1_restarts = calls
            .iter()
            .filter(|c| c.starts_with("launchctl bootstrap ") && c.contains("dev.slice.merge.legacy-m1.plist"))
            .count();
        assert_eq!(m1_restarts, 1, "unrestored legacy-m1 must not be restarted during rollback: {calls:?}");
    } else {
        assert!(
            calls
                .iter()
                .any(|c| c == "systemctl --user restart slice-api-api-a.service"),
            "unaffected api-a must be restarted during rollback: {calls:?}"
        );
        assert!(
            calls
                .iter()
                .any(|c| c == "systemctl --user restart slice-merge-legacy-m2.service"),
            "restored legacy-m2 must be restarted during rollback: {calls:?}"
        );
        let m1_restarts = calls
            .iter()
            .filter(|c| *c == "systemctl --user restart slice-merge-legacy-m1.service")
            .count();
        assert_eq!(
            m1_restarts, 1,
            "unrestored legacy-m1 must not be restarted during rollback: {calls:?}"
        );
    }
}
