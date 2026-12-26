//! `slice-merge install` and `status --json`, run as processes of the built binary with a temp HOME, temp XDG folders,
//! fake `systemctl`, `loginctl` and `launchctl` (`SLICE_MERGE_TOOLS`) and a fake GitHub for the code exchange
//! (`SLICE_MERGE_API_URL`). The environment is cleared first, so no run reaches the real `~/.config`, `~/.local`,
//! user service manager or GitHub.

#![cfg(unix)]

#[path = "../src/testing/fake_github.rs"]
mod fake_github;

use fake_github::FakeGithub;
use serde_json::{Value, json};
use slice_core::fingerprint::code_fingerprint;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

/// Stands in for a PEM key: a test fails if any output shows it.
const KEY: &str =
    "-----BEGIN RSA PRIVATE KEY-----\nTESTKEYMATERIALxyz123\n-----END RSA PRIVATE KEY-----\n";
const SECRET: &str = "webhook-SECRET-value";
const BIN: &str = ".local/share/slice/merge/slice-merge";

const SYSTEMCTL: &str = r#"#!/bin/sh
d=$(dirname "$0")
echo "systemctl $*" >> "$d/calls"
case "$*" in
  *" show "*) if [ -e "$d/show-$3" ]; then cat "$d/show-$3"; elif [ -e "$d/show" ]; then cat "$d/show"; else printf 'ActiveState=active\nResult=success\n'; fi ;;
  *" restart "*) [ ! -e "$d/after-restart-$3" ] || mv "$d/after-restart-$3" "$d/show-$3"; if [ -e "$d/restart-fails" ]; then echo "Job failed." >&2; exit 1; fi ;;
  *" try-restart "*) [ ! -e "$d/after-restart-$3" ] || mv "$d/after-restart-$3" "$d/show-$3" ;;
  *" show-environment"*) if [ -e "$d/no-bus" ]; then echo "Failed to connect to bus: No medium found" >&2; exit 1; fi ;;
  *" disable "*) if [ -e "$d/disable-fails" ]; then echo "Failed to disable unit: Access denied" >&2; exit 1; fi ;;
esac
exit 0
"#;

const LOGINCTL: &str = r#"#!/bin/sh
d=$(dirname "$0")
echo "loginctl $*" >> "$d/calls"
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
      gui/*/dev.slice.merge.*)
        app=${2##*dev.slice.merge.}
        if [ -e "$d/show-launch-$app" ]; then
          cat "$d/show-launch-$app"
        elif [ -e "$d/show-launch" ]; then
          cat "$d/show-launch"
        else
          printf '\tstate = running\n\tpid = 42\n'
        fi
        ;;
      gui/*)
        if [ -e "$d/no-bus" ]; then echo "Failed to connect to bus: No medium found" >&2; exit 1; fi
        ;;
    esac
    ;;
  bootstrap)
    base=$(basename "$3" .plist)
    app=${base#dev.slice.merge.}
    [ ! -e "$d/after-restart-launch-$app" ] || mv "$d/after-restart-launch-$app" "$d/show-launch-$app"
    if [ -e "$d/restart-fails" ]; then echo "Job failed." >&2; exit 1; fi
    ;;
  load)
    if [ -e "$d/restart-fails" ]; then echo "Job failed." >&2; exit 1; fi
    ;;
  bootout)
    if [ -e "$d/disable-fails" ]; then echo "Failed to bootout agent: Access denied" >&2; exit 1; fi
    ;;
esac
exit 0
"#;

/// A temp server: `home`, `xdg-config`, `xdg-state`, the fake `tools`, and the fake GitHub it exchanges codes with.
struct Server {
    dir: tempfile::TempDir,
    home: PathBuf,
    xdg: bool,
    github: FakeGithub,
}

impl Server {
    /// A server whose XDG folders are set (`xdg`) or left to their `~/.config` and `~/.local/state` defaults.
    fn new(xdg: bool) -> Server {
        Server::with_home(xdg, "home")
    }

    fn with_home(xdg: bool, home: &str) -> Server {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join(home);
        std::fs::create_dir_all(&home).unwrap();
        let tools = dir.path().join("tools");
        std::fs::create_dir(&tools).unwrap();
        for (name, script) in [
            ("systemctl", SYSTEMCTL),
            ("loginctl", LOGINCTL),
            ("launchctl", LAUNCHCTL),
        ] {
            write_script(&tools.join(name), script);
        }
        Server {
            dir,
            home,
            xdg,
            github: FakeGithub::start(),
        }
    }

    fn tools(&self) -> PathBuf {
        self.dir.path().join("tools")
    }

    fn config_root(&self) -> PathBuf {
        match self.xdg {
            true => self.dir.path().join("xdg-config"),
            false => self.home.join(".config"),
        }
    }

    fn state_root(&self) -> PathBuf {
        match self.xdg {
            true => self.dir.path().join("xdg-state"),
            false => self.home.join(".local/state"),
        }
    }

    fn app_dir(&self, app: &str) -> PathBuf {
        self.config_root().join("slice-merge/apps").join(app)
    }

    fn unit(&self, app: &str) -> PathBuf {
        if cfg!(target_os = "macos") {
            self.home
                .join("Library/LaunchAgents")
                .join(format!("dev.slice.merge.{app}.plist"))
        } else {
            self.config_root()
                .join("systemd/user")
                .join(format!("slice-merge-{app}.service"))
        }
    }

    fn mark_failed_all(&self) {
        std::fs::write(
            self.tools().join("show"),
            "ActiveState=failed\nResult=exit-code\n",
        )
        .unwrap();
        std::fs::write(
            self.tools().join("show-launch"),
            "\tstate = not running\n\tlast exit code = 78: exit-code\n",
        )
        .unwrap();
    }

    fn mark_fail_after_restart(&self, app: &str) {
        std::fs::write(
            self.tools()
                .join(format!("after-restart-slice-merge-{app}.service")),
            "ActiveState=activating\nResult=exit-code\n",
        )
        .unwrap();
        std::fs::write(
            self.tools().join(format!("after-restart-launch-{app}")),
            "\tstate = not running\n\tlast exit code = 1\n",
        )
        .unwrap();
    }

    fn clear_app_state(&self, app: &str) {
        let _ = std::fs::remove_file(self.tools().join(format!("show-slice-merge-{app}.service")));
        let _ = std::fs::remove_file(self.tools().join(format!("show-launch-{app}")));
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

    /// Runs `exe` (the built binary unless given) with `args` and `stdin`, in a cleared environment.
    fn run_exe(&self, exe: &Path, args: &[&str], stdin: &str) -> Output {
        self.run_env(exe, args, stdin, &[])
    }

    /// Runs the built binary as [`Server::run`] does, with `var` set to `value` on top of the usual environment.
    fn run_with(&self, args: &[&str], stdin: &str, (var, value): (&str, &Path)) -> Output {
        let exe = Path::new(env!("CARGO_BIN_EXE_slice-merge"));
        self.run_env(exe, args, stdin, &[(var, value)])
    }

    fn run_env(&self, exe: &Path, args: &[&str], stdin: &str, env: &[(&str, &Path)]) -> Output {
        let mut command = Command::new(exe);
        command
            .args(args)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", &self.home)
            .env("USER", "tester")
            .env("SLICE_MERGE_TOOLS", self.tools())
            .env("SLICE_MERGE_API_URL", &self.github.url)
            .env("SLICE_MERGE_WATCH_SECS", "0")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if self.xdg {
            command
                .env("XDG_CONFIG_HOME", self.config_root())
                .env("XDG_STATE_HOME", self.state_root());
        }
        command.envs(env.iter().copied());
        // A binary a test just wrote can be "busy" for a moment while another test thread forks with its write
        // handle open (Linux ETXTBSY): try again briefly.
        let mut tries = 0;
        let mut child = loop {
            match command.spawn() {
                Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy && tries < 50 => {
                    tries += 1;
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
                spawned => break spawned.unwrap(),
            }
        };
        let mut input = child.stdin.take().unwrap();
        // The binary may refuse before reading all of it.
        let _ = input.write_all(stdin.as_bytes());
        drop(input);
        let out = child.wait_with_output().unwrap();
        for stream in [&out.stdout, &out.stderr] {
            let text = String::from_utf8_lossy(stream);
            assert!(
                !text.contains("TESTKEYMATERIAL")
                    && !text.contains("BEGIN RSA")
                    && !text.contains(SECRET)
                    && !text.contains(CODE_MARK),
                "{args:?} printed key material: {text}"
            );
        }
        out
    }

    fn run(&self, args: &[&str], stdin: &str) -> Output {
        self.run_exe(Path::new(env!("CARGO_BIN_EXE_slice-merge")), args, stdin)
    }

    fn ok(&self, args: &[&str], stdin: &str) -> Value {
        let out = self.run(args, stdin);
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8(out.stdout).unwrap();
        assert_eq!(stdout.lines().count(), 1, "one line: {stdout}");
        serde_json::from_str(stdout.trim()).unwrap()
    }

    /// The error sentence of a failed run that printed nothing on stdout.
    fn err(&self, args: &[&str], stdin: &str) -> String {
        let (e, stdout) = self.failed(args, stdin);
        assert!(stdout.is_empty(), "{stdout}");
        e
    }

    /// The error sentence and stdout of a failed run.
    fn failed(&self, args: &[&str], stdin: &str) -> (String, String) {
        let out = self.run(args, stdin);
        assert!(!out.status.success(), "{args:?} should fail");
        (
            String::from_utf8(out.stderr).unwrap(),
            String::from_utf8(out.stdout).unwrap(),
        )
    }

    /// The calls that change something: every call but the reads (`show`, `show-environment`, `launchctl print`).
    fn changes(&self) -> Vec<String> {
        self.calls()
            .into_iter()
            .filter(|c| !c.contains(" show") && !c.starts_with("launchctl print "))
            .collect()
    }

    /// Stages this build as Slice's upload with build id `id` and returns its path.
    fn stage(&self, id: &str) -> PathBuf {
        let upload = self
            .home
            .join(".local/share/slice/merge")
            .join(id)
            .join("slice-merge");
        std::fs::create_dir_all(upload.parent().unwrap()).unwrap();
        std::fs::copy(env!("CARGO_BIN_EXE_slice-merge"), &upload).unwrap();
        upload
    }

    fn install(&self, app: &str, id: u64) -> Value {
        self.ok(&["install"], &self.grant(app, id))
    }

    /// A grant whose code the fake GitHub exchanges for App `app` with ID `id`.
    fn grant(&self, app: &str, id: u64) -> String {
        let code = code(app, id);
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
                "webhook_secret": SECRET,
                "client_secret": "client-x",
            }),
        );
        json!({"code": code, "owner": "octo"}).to_string()
    }

    /// The codes exchanged so far.
    fn exchanges(&self) -> usize {
        self.github
            .requests()
            .iter()
            .filter(|r| r.method == "POST" && r.path.starts_with("/app-manifests/"))
            .count()
    }
}

/// Marks every setup code, so a test fails if any output shows one.
const CODE_MARK: &str = "SeTuPcOdE";

fn code(app: &str, id: u64) -> String {
    format!("{CODE_MARK}_{app}_{id}")
}

/// Writes an executable script through a child, not `fs::write`: a concurrent test's fork could hold our write handle
/// open and make running the script fail with ETXTBSY.
fn write_script(path: &Path, script: &str) {
    let mut writer = Command::new("/bin/sh")
        .args(["-c", "cat > \"$1\" && chmod 755 \"$1\"", "sh"])
        .arg(path)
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

fn mode(path: &Path) -> u32 {
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[test]
fn install_writes_the_app_starts_its_service_and_status_reports_it() {
    for xdg in [false, true] {
        let s = Server::new(xdg);
        let status = s.install("slice-merge-octo", 42);
        assert_eq!(status["app"], "slice-merge-octo");
        assert_eq!(status["app_id"], 42);
        assert_eq!(status["service"], json!({"state": "running"}));
        assert_eq!(status["interval_secs"], 30);
        assert_eq!(status["last_poll"], Value::Null);
        assert_eq!(
            status["linger"],
            if cfg!(target_os = "macos") {
                Value::Null
            } else {
                json!(true)
            }
        );
        assert_eq!(status["version"], env!("CARGO_PKG_VERSION"));

        let dir = s.app_dir("slice-merge-octo");
        assert_eq!(mode(&dir), 0o700);
        assert_eq!(std::fs::read_to_string(dir.join("app.pem")).unwrap(), KEY);
        assert_eq!(mode(&dir.join("app.pem")), 0o600);
        assert_eq!(
            std::fs::read_to_string(dir.join("webhook-secret")).unwrap(),
            SECRET
        );
        assert_eq!(mode(&dir.join("webhook-secret")), 0o600);
        let config: Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join("config.json")).unwrap())
                .unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.join("installed")).unwrap(),
            code_fingerprint(&code("slice-merge-octo", 42))
        );
        assert_eq!(mode(&dir.join("installed")), 0o600);
        let state_dir = s.state_root().join("slice-merge/apps/slice-merge-octo");
        assert_eq!(
            config,
            json!({"app_id": 42, "key_path": dir.join("app.pem"), "state_dir": state_dir})
        );
        assert_eq!(mode(&state_dir), 0o700);

        let bin = s.home.join(BIN);
        assert_eq!(mode(&bin), 0o700);
        assert_eq!(
            std::fs::read(&bin).unwrap(),
            std::fs::read(env!("CARGO_BIN_EXE_slice-merge")).unwrap()
        );
        let unit = std::fs::read_to_string(s.unit("slice-merge-octo")).unwrap();
        if cfg!(target_os = "macos") {
            for part in [
                "<string>dev.slice.merge.slice-merge-octo</string>",
                &format!("<string>{}</string>", bin.display()),
                &format!("<string>{}</string>", dir.join("config.json").display()),
                "<key>KeepAlive</key>",
            ] {
                assert!(unit.contains(part), "{part} in {unit}");
            }
            let calls = s.calls();
            assert!(
                calls.iter().any(|c| c.starts_with("launchctl bootstrap gui/")
                    && c.contains("dev.slice.merge.slice-merge-octo.plist")),
                "{calls:?}"
            );
        } else {
            let exec = format!(
                "ExecStart=\"{}\" --config \"{}\" run",
                bin.display(),
                dir.join("config.json").display()
            );
            for line in [
                exec.as_str(),
                "Restart=always",
                "RestartSec=10",
                "WantedBy=default.target",
            ] {
                assert!(unit.lines().any(|l| l == line), "{line} in {unit}");
            }

            let calls = s.calls();
            let at = |call: &str| {
                calls
                    .iter()
                    .position(|c| c == call)
                    .unwrap_or_else(|| panic!("{call} in {calls:?}"))
            };
            let unit_name = "slice-merge-slice-merge-octo.service";
            assert!(
                at("systemctl --user daemon-reload")
                    < at(&format!("systemctl --user enable {unit_name}"))
            );
            assert!(
                at(&format!("systemctl --user enable {unit_name}"))
                    < at(&format!("systemctl --user restart {unit_name}"))
            );
            assert!(
                calls.iter().any(|c| c == "loginctl enable-linger"),
                "{calls:?}"
            );
        }

        // The only App is picked without --app.
        assert_eq!(status_now(&status, &s), status);
        assert_eq!(s.ok(&["status", "--json"], "")["app_id"], 42);
    }
}

/// `status` with the `now` of a later run.
fn status_now(status: &Value, s: &Server) -> Value {
    let mut later = s.ok(
        &["--app", status["app"].as_str().unwrap(), "status", "--json"],
        "",
    );
    later["now"] = status["now"].clone();
    later
}

#[test]
fn a_reinstall_upgrades_in_place_and_keeps_the_fields_a_person_added() {
    let s = Server::new(true);
    s.install("app-a", 1);
    let path = s.app_dir("app-a").join("config.json");
    let mut config: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    config["interval_secs"] = json!(5);
    config["jev_key_path"] = json!("/somewhere/jev.key");
    config["webhook"] = json!({"listen": "127.0.0.1:8787", "secret_path": "/w"});
    config["key_path"] = json!("/old/key.pem");
    std::fs::write(&path, config.to_string()).unwrap();

    let status = s.install("app-a", 2);
    assert_eq!(status["app_id"], 2);
    assert_eq!(status["interval_secs"], 5);
    let config: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(config["interval_secs"], 5);
    assert_eq!(config["jev_key_path"], "/somewhere/jev.key");
    assert_eq!(config["webhook"]["listen"], "127.0.0.1:8787");
    assert_eq!(
        config["key_path"],
        json!(s.app_dir("app-a").join("app.pem"))
    );
    assert_eq!(mode(&path), 0o600);
}

#[test]
fn a_new_binary_restarts_every_other_running_app_and_install_clears_the_staging_folders() {
    let s = Server::new(false);
    s.install("app-a", 1);
    s.install("app-b", 2);
    let calls = s.calls();
    let restarts = calls
        .iter()
        .filter(|c| {
            if cfg!(target_os = "macos") {
                c.starts_with("launchctl bootstrap ") && c.contains("dev.slice.merge.app-a.plist")
            } else {
                c.contains("restart slice-merge-app-a")
            }
        })
        .count();
    assert_eq!(
        restarts, 1,
        "an unchanged binary restarts nobody else: {calls:?}"
    );

    // Slice uploads a new build to a staging folder and runs install from there.
    let staging = s.home.join(".local/share/slice/merge");
    let id = "0123456789abcdef".repeat(4);
    let upload = staging.join(&id).join("slice-merge");
    std::fs::create_dir_all(upload.parent().unwrap()).unwrap();
    std::fs::copy(env!("CARGO_BIN_EXE_slice-merge"), &upload).unwrap();
    // Another client's fresh staging folder must survive this install.
    let other_id = "fedcba9876543210".repeat(4);
    let other_upload = staging.join(&other_id).join("slice-merge");
    std::fs::create_dir_all(other_upload.parent().unwrap()).unwrap();
    std::fs::copy(env!("CARGO_BIN_EXE_slice-merge"), &other_upload).unwrap();
    std::fs::write(s.home.join(BIN), "the old build").unwrap();
    let keep = [
        staging.join(id.to_uppercase()),
        staging.join("notes"),
        staging.join(&id[1..]),
    ];
    for dir in &keep {
        std::fs::create_dir_all(dir).unwrap();
    }
    s.clear_calls();

    let out = s.run_exe(&upload, &["install"], &s.grant("app-b", 2));
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let calls = s.calls();
    if cfg!(target_os = "macos") {
        assert!(
            calls
                .iter()
                .any(|c| c.starts_with("launchctl bootstrap ")
                    && c.contains("dev.slice.merge.app-a.plist")),
            "running other app reloaded: {calls:?}"
        );
        assert!(
            calls
                .iter()
                .any(|c| c.starts_with("launchctl bootstrap ")
                    && c.contains("dev.slice.merge.app-b.plist")),
            "{calls:?}"
        );
    } else {
        assert!(
            calls
                .iter()
                .any(|c| c == "systemctl --user try-restart slice-merge-app-a.service"),
            "only while it runs: {calls:?}"
        );
        assert!(
            !calls
                .iter()
                .any(|c| c == "systemctl --user restart slice-merge-app-a.service"),
            "{calls:?}"
        );
        assert!(
            calls
                .iter()
                .any(|c| c == "systemctl --user restart slice-merge-app-b.service"),
            "{calls:?}"
        );
    }
    assert_eq!(
        std::fs::read(s.home.join(BIN)).unwrap(),
        std::fs::read(env!("CARGO_BIN_EXE_slice-merge")).unwrap()
    );
    assert!(!staging.join(&id).exists(), "the staging folder is gone");
    assert!(
        other_upload.exists(),
        "a concurrent client's fresh staging folder is kept"
    );
    for dir in &keep {
        assert!(dir.exists(), "{} is kept", dir.display());
    }

    // Unchanged bytes: only this App restarts.
    s.clear_calls();
    s.install("app-b", 2);
    assert!(
        !s.calls().iter().any(|c| c.contains("app-a")),
        "{:?}",
        s.calls()
    );
}

#[test]
fn with_several_apps_status_needs_app_and_an_unknown_app_names_the_ones_there() {
    let s = Server::new(true);
    let e = s.err(&["status", "--json"], "");
    assert!(
        e.contains("config.json"),
        "no App yet: the old single config path: {e}"
    );
    s.install("app-a", 1);
    s.install("app-b", 2);
    let e = s.err(&["status", "--json"], "");
    assert!(
        e.contains("app-a") && e.contains("app-b") && e.contains("--app"),
        "{e}"
    );
    let out = s.run(&["--app", "app-c", "status", "--json"], "");
    assert_eq!(out.status.code(), Some(3));
    assert_eq!(
        String::from_utf8(out.stderr).unwrap(),
        "slice-merge: The merge App app-c isn't installed on this server.\n"
    );
    for args in [
        &["--app", "app-c", "pause", "--all"][..],
        &["--app", "app-c", "log"],
    ] {
        assert_eq!(s.run(args, "").status.code(), Some(3), "{args:?}");
    }
    assert_eq!(
        s.ok(&["--app", "app-b", "status", "--json"], "")["app_id"],
        2
    );
}

#[test]
fn status_reports_the_last_poll_a_failed_service_and_a_broken_pause_file() {
    let s = Server::new(true);
    s.install("app-a", 1);
    let state = s.state_root().join("slice-merge/apps/app-a");
    std::fs::write(
        state.join("status.json"),
        r#"{"at": 1700000000, "error": "rate limited"}"#,
    )
    .unwrap();
    s.mark_failed_all();
    let status = s.ok(&["--app", "app-a", "status", "--json"], "");
    assert_eq!(status["last_poll"], 1700000000);
    assert_eq!(status["last_error"], "rate limited");
    assert_eq!(status["service"]["state"], "failed");
    assert!(
        status["service"]["detail"]
            .as_str()
            .unwrap()
            .contains("exit-code")
    );

    std::fs::write(state.join("status.json"), "not json").unwrap();
    std::fs::write(state.join("pause.json"), "{").unwrap();
    std::fs::remove_file(s.unit("app-a")).unwrap();
    let status = s.ok(&["--app", "app-a", "status", "--json"], "");
    assert_eq!(status["service"], json!({"state": "not_installed"}));
    assert_eq!(status["last_poll"], Value::Null);
    let error = status["last_error"].as_str().unwrap();
    assert!(
        error.contains("status.json") && !error.contains("pause"),
        "{error}"
    );
    assert!(
        status["pause"]["all"].is_object(),
        "a broken pause file counts as paused"
    );
}

#[test]
fn bad_grants_are_refused_without_showing_the_code_and_write_nothing() {
    let s = Server::new(true);
    let good = json!({"code": code("a", 1), "owner": "o"}).to_string();
    let cases = [
        String::new(),
        "   \n".into(),
        "{".into(),
        good[..good.len() - 3].to_string(),
        json!({"code": 1, "owner": code("a", 1)}).to_string(),
        json!({"code": code("a", 1), "owner": "o", "extra": code("a", 1)}).to_string(),
        json!({"code": code("a", 1)}).to_string(),
        json!({"code": "a/b", "owner": "o"}).to_string(),
        json!({"app": "a", "app_id": 1, "owner": "o", "key": KEY}).to_string(),
        format!("{good} {good}"),
        "x".repeat(2 << 20),
    ];
    for input in &cases {
        let e = s.err(&["install"], input);
        assert_eq!(e.trim_end().lines().count(), 1, "one sentence: {e}");
    }
    let e = s.err(&["install"], "{\"code\": \"abc");
    assert_eq!(
        e,
        "slice-merge: The setup data from Slice didn't arrive whole.\n"
    );
    assert_eq!(s.exchanges(), 0);
    assert!(!s.config_root().exists(), "nothing written");
    assert!(!s.home.join(BIN).exists());
    assert!(s.changes().is_empty(), "{:?}", s.calls());
    // Whitespace around a good grant is fine.
    s.ok(&["install"], &format!("\n  {}  \n", s.grant("a", 1)));
}

#[test]
fn a_code_github_refuses_says_to_start_again_and_installs_nothing() {
    let s = Server::new(true);
    for (status, used) in [(404, "used"), (422, "expired")] {
        let code = code(used, 1);
        s.github.route(
            "POST",
            &format!("/app-manifests/{code}/conversions"),
            status,
            json!({"message": format!("Not Found {code}")}),
        );
        let (e, stdout) = s.failed(
            &["install"],
            &json!({"code": code, "owner": "o"}).to_string(),
        );
        assert_eq!(
            e,
            "slice-merge: GitHub didn't accept the setup code: it was already used or is more than an hour old. \
             Start Set up merge App again.\n"
        );
        assert_eq!(
            stdout, "{\"code_spent\":true}\n",
            "Slice drops a code GitHub refused"
        );
    }
    let code = code("broken", 1);
    s.github.route(
        "POST",
        &format!("/app-manifests/{code}/conversions"),
        500,
        json!({"message": format!("oops {code}")}),
    );
    // GitHub failing on its side leaves the code usable: nothing on stdout, so Slice keeps it for Try again.
    let e = s.err(
        &["install"],
        &json!({"code": code, "owner": "o"}).to_string(),
    );
    assert!(e.contains("500") && e.contains("oops"), "{e}");
    assert_eq!(s.exchanges(), 3);
    assert!(!s.config_root().exists(), "nothing written");
}

#[test]
fn a_failed_install_still_clears_the_staging_folders() {
    let s = Server::new(true);
    let staging = s.home.join(".local/share/slice/merge");
    let upload = staging.join("ab".repeat(32)).join("slice-merge");
    std::fs::create_dir_all(upload.parent().unwrap()).unwrap();
    std::fs::copy(env!("CARGO_BIN_EXE_slice-merge"), &upload).unwrap();
    let out = s.run_exe(&upload, &["install"], "{\"code\"");
    assert!(!out.status.success());
    assert!(
        !upload.parent().unwrap().exists(),
        "the staging folder is gone"
    );
}

#[test]
fn install_deletes_temp_files_a_killed_install_left() {
    let s = Server::new(true);
    s.install("app-a", 1);
    let dir = s.app_dir("app-a");
    let left = dir.join("app.4242.0.tmp");
    std::fs::write(&left, KEY).unwrap();
    std::fs::write(dir.join("notes.txt"), "mine").unwrap();
    s.install("app-a", 1);
    assert!(!left.exists(), "the stale temp file is gone");
    assert!(dir.join("notes.txt").exists());
}

#[test]
fn install_refuses_symlinked_app_folders_keys_and_binaries() {
    let s = Server::new(true);
    let elsewhere = s.dir.path().join("elsewhere");
    std::fs::create_dir(&elsewhere).unwrap();

    let dir = s.app_dir("app-a");
    std::fs::create_dir_all(dir.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(&elsewhere, &dir).unwrap();
    let (e, stdout) = s.failed(&["install"], &s.grant("app-a", 1));
    assert!(e.contains("symbolic link") && e.contains("app-a"), "{e}");
    assert_eq!(
        serde_json::from_str::<Value>(&stdout).unwrap(),
        json!({"code_spent": true, "app": "app-a", "app_id": 1, "key_saved": false}),
        "after the exchange the App is reported"
    );
    assert_eq!(std::fs::read_dir(&elsewhere).unwrap().count(), 0);
    std::fs::remove_file(&dir).unwrap();

    std::fs::create_dir(&dir).unwrap();
    std::os::unix::fs::symlink(elsewhere.join("key"), dir.join("app.pem")).unwrap();
    let (e, _) = s.failed(&["install"], &s.grant("app-a", 1));
    assert!(e.contains("symbolic link") && e.contains("app.pem"), "{e}");
    assert!(!elsewhere.join("key").exists());
    std::fs::remove_file(dir.join("app.pem")).unwrap();

    let bin = s.home.join(BIN);
    std::fs::create_dir_all(bin.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(elsewhere.join("bin"), &bin).unwrap();
    let e = s.err(&["install"], &s.grant("app-a", 1));
    assert!(
        e.contains("symbolic link") && e.contains("slice-merge"),
        "{e}"
    );
    assert!(!elsewhere.join("bin").exists());
}

#[test]
fn a_home_systemd_cannot_hold_is_refused_and_spaces_are_quoted() {
    let s = Server::with_home(false, "we\"ird");
    let e = s.err(&["install"], &s.grant("app-a", 1));
    assert!(e.contains("HOME") || e.contains("character"), "{e}");
    assert!(s.calls().is_empty(), "{:?}", s.calls());

    let s = Server::with_home(false, "my home 100%");
    s.install("app-a", 1);
    let unit = std::fs::read_to_string(s.unit("app-a")).unwrap();
    if cfg!(target_os = "macos") {
        let bin = s.home.join(BIN).display().to_string();
        assert!(unit.contains(&format!("<string>{bin}</string>")), "{unit}");
    } else {
        let bin = s.home.join(BIN).display().to_string().replace('%', "%%");
        assert!(
            unit.contains(&format!("ExecStart=\"{bin}\" --config \"")),
            "{unit}"
        );
    }
}

#[test]
fn xdg_folders_systemd_cannot_hold_are_refused_before_the_code_is_spent() {
    for var in ["XDG_CONFIG_HOME", "XDG_STATE_HOME"] {
        let s = Server::new(true);
        let weird = s.dir.path().join("we\"ird");
        let out = s.run_with(&["install"], &s.grant("app-a", 1), (var, &weird));
        assert!(!out.status.success(), "{var}");
        let e = String::from_utf8(out.stderr).unwrap();
        assert!(e.contains("character"), "{var}: {e}");
        assert_eq!(s.exchanges(), 0, "{var}: the code is still unused");
        assert!(s.calls().is_empty(), "{var}: {:?}", s.calls());
    }
}

#[test]
fn a_refusal_that_needs_no_app_name_comes_before_the_code_is_spent() {
    let s = Server::new(true);
    let elsewhere = s.dir.path().join("elsewhere");
    std::fs::create_dir(&elsewhere).unwrap();
    let bin = s.home.join(BIN);
    std::fs::create_dir_all(bin.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(elsewhere.join("bin"), &bin).unwrap();
    let e = s.err(&["install"], &s.grant("app-a", 1));
    assert!(e.contains("symbolic link"), "{e}");
    assert_eq!(s.exchanges(), 0, "the code is still unused");
}

/// Every file under `dir` with its bytes, sorted by path.
fn snapshot(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut files = Vec::new();
    let mut todo = vec![dir.to_path_buf()];
    while let Some(dir) = todo.pop() {
        for entry in std::fs::read_dir(&dir).unwrap().flatten() {
            if entry.file_type().unwrap().is_dir() {
                todo.push(entry.path());
            } else {
                files.push((entry.path(), std::fs::read(entry.path()).unwrap()));
            }
        }
    }
    files.sort();
    files
}

#[test]
fn upgrade_installs_the_staged_build_restarts_every_app_and_keeps_their_key_config_and_state() {
    let s = Server::new(false);
    s.install("app-a", 1);
    s.install("app-b", 2);
    assert!(
        s.run(&["--app", "app-a", "pause", "--all", "--by", "kk"], "")
            .status
            .success()
    );
    let path = s.app_dir("app-a").join("config.json");
    let mut config: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    config["interval_secs"] = json!(300);
    std::fs::write(&path, config.to_string()).unwrap();
    let kept = (
        snapshot(&s.config_root().join("slice-merge")),
        snapshot(&s.state_root().join("slice-merge")),
    );

    // An older build runs; Slice uploads this one to a staging folder and runs upgrade from there.
    std::fs::write(s.home.join(BIN), "the old build").unwrap();
    let staging = s.home.join(".local/share/slice/merge");
    let id = "fedcba9876543210".repeat(4);
    let upload = staging.join(&id).join("slice-merge");
    std::fs::create_dir_all(upload.parent().unwrap()).unwrap();
    std::fs::copy(env!("CARGO_BIN_EXE_slice-merge"), &upload).unwrap();
    let exchanges = s.exchanges();
    s.clear_calls();

    let out = s.run_exe(&upload, &["--app", "app-a", "upgrade"], "");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert_eq!(stdout.lines().count(), 1, "one line: {stdout}");
    let status: Value = serde_json::from_str(stdout.trim()).unwrap();
    assert_eq!(status["app"], "app-a");
    assert_eq!(status["app_id"], 1);
    assert_eq!(status["interval_secs"], 300);
    assert_eq!(status["pause"]["all"]["by"], "kk");
    assert_eq!(
        std::fs::read(s.home.join(BIN)).unwrap(),
        std::fs::read(env!("CARGO_BIN_EXE_slice-merge")).unwrap()
    );
    assert_eq!(mode(&s.home.join(BIN)), 0o700);
    assert!(!staging.join(&id).exists(), "the staging folder is gone");
    let calls = s.calls();
    if cfg!(target_os = "macos") {
        for app in ["app-a", "app-b"] {
            assert!(
                calls.iter().any(|c| c.starts_with("launchctl bootstrap ")
                    && c.contains(&format!("dev.slice.merge.{app}.plist"))),
                "{app} in {calls:?}"
            );
        }
    } else {
        for restart in [
            "systemctl --user restart slice-merge-app-a.service",
            "systemctl --user try-restart slice-merge-app-b.service",
        ] {
            assert!(calls.iter().any(|c| c == restart), "{restart} in {calls:?}");
        }
        assert!(
            !calls.iter().any(|c| c.contains("enable")),
            "the service files stay as they are: {calls:?}"
        );
    }
    assert_eq!(s.exchanges(), exchanges, "no code is exchanged");
    assert_eq!(
        (
            snapshot(&s.config_root().join("slice-merge")),
            snapshot(&s.state_root().join("slice-merge")),
        ),
        kept,
        "keys, configs and state are untouched"
    );

    // The same build again: nothing to install; only the App asked for restarts, so a second Upgrade fixes a service
    // that didn't restart the first time.
    std::fs::create_dir_all(upload.parent().unwrap()).unwrap();
    std::fs::copy(env!("CARGO_BIN_EXE_slice-merge"), &upload).unwrap();
    s.clear_calls();
    let again = s.run_exe(&upload, &["--app", "app-a", "upgrade"], "");
    assert!(again.status.success());
    let restarts: Vec<String> = s
        .calls()
        .into_iter()
        .filter(|c| {
            if cfg!(target_os = "macos") {
                c.starts_with("launchctl bootstrap ")
            } else {
                c.contains("restart")
            }
        })
        .collect();
    if cfg!(target_os = "macos") {
        assert_eq!(restarts.len(), 1, "{restarts:?}");
        assert!(
            restarts[0].contains("dev.slice.merge.app-a.plist"),
            "{restarts:?}"
        );
    } else {
        assert_eq!(
            restarts,
            ["systemctl --user restart slice-merge-app-a.service"]
        );
    }
    assert!(!staging.join(&id).exists());
}

#[test]
fn upgrade_with_the_apps_config_broken_still_installs_restarts_and_clears_staging_then_says_why() {
    let s = Server::new(false);
    s.install("app-a", 1);
    s.install("app-b", 2);
    std::fs::write(s.app_dir("app-a").join("config.json"), "garbage").unwrap();
    std::fs::write(s.home.join(BIN), "the old build").unwrap();
    let staging = s.home.join(".local/share/slice/merge");
    let id = "0123456789abcdef".repeat(4);
    let upload = staging.join(&id).join("slice-merge");
    std::fs::create_dir_all(upload.parent().unwrap()).unwrap();
    std::fs::copy(env!("CARGO_BIN_EXE_slice-merge"), &upload).unwrap();
    s.clear_calls();

    let out = s.run_exe(&upload, &["--app", "app-a", "upgrade"], "");
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("is invalid"), "{stderr}");
    assert!(
        std::fs::read(s.home.join(BIN)).unwrap()
            == std::fs::read(env!("CARGO_BIN_EXE_slice-merge")).unwrap(),
        "the new build is installed"
    );
    assert!(!staging.join(&id).exists(), "the staging folder is gone");
    let calls = s.calls();
    if cfg!(target_os = "macos") {
        for app in ["app-a", "app-b"] {
            assert!(
                calls.iter().any(|c| c.starts_with("launchctl bootstrap ")
                    && c.contains(&format!("dev.slice.merge.{app}.plist"))),
                "{app} in {calls:?}"
            );
        }
    } else {
        for restart in [
            "systemctl --user restart slice-merge-app-a.service",
            "systemctl --user try-restart slice-merge-app-b.service",
        ] {
            assert!(calls.iter().any(|c| c == restart), "{restart} in {calls:?}");
        }
    }
}

/// rc1: the App's config broken and its service not restarting: upgrade says both, not only the config.
#[test]
fn upgrade_with_the_apps_config_broken_and_its_service_not_restarting_says_both() {
    let s = Server::new(false);
    s.install("app-a", 1);
    std::fs::write(s.app_dir("app-a").join("config.json"), "garbage").unwrap();
    std::fs::write(s.tools().join("restart-fails"), "").unwrap();
    s.clear_calls();
    let out = s.run(&["--app", "app-a", "upgrade"], "");
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("is invalid"), "{stderr}");
    assert!(
        stderr.contains("app-a's service didn't restart"),
        "{stderr}"
    );
}

#[test]
fn upgrade_of_an_app_this_server_doesnt_have_changes_nothing() {
    let s = Server::new(true);
    s.install("app-a", 1);
    std::fs::write(s.home.join(BIN), "the old build").unwrap();
    s.clear_calls();
    let out = s.run(&["--app", "app-c", "upgrade"], "");
    assert_eq!(out.status.code(), Some(3));
    assert_eq!(std::fs::read(s.home.join(BIN)).unwrap(), b"the old build");
    assert!(s.changes().is_empty(), "{:?}", s.calls());
    for args in [
        &["upgrade", "now"][..],
        &["--config", "/x", "upgrade", "--all"],
    ] {
        assert!(s.err(args, "").contains("usage"), "{args:?}");
    }
}

#[test]
fn a_service_manager_that_doesnt_answer_is_refused_before_the_code_is_spent() {
    let s = Server::new(true);
    std::fs::write(s.tools().join("no-bus"), "").unwrap();
    let e = s.err(&["install"], &s.grant("app-a", 1));
    assert!(
        e.contains("service manager doesn't answer") && e.contains("Failed to connect to bus"),
        "{e}"
    );
    assert_eq!(s.exchanges(), 0, "the code is still unused");
    assert!(!s.config_root().exists(), "nothing written");
    assert!(!s.home.join(BIN).exists());

    // No service manager binary at all.
    let manager = if cfg!(target_os = "macos") {
        "launchctl"
    } else {
        "systemctl"
    };
    std::fs::remove_file(s.tools().join(manager)).unwrap();
    let e = s.err(&["install"], &s.grant("app-a", 1));
    assert!(e.contains(&format!("Can't run {manager}")), "{e}");
    assert_eq!(s.exchanges(), 0);
    assert!(!s.config_root().exists());
}

#[test]
fn no_room_for_the_binary_is_refused_before_the_code_is_spent() {
    let s = Server::new(true);
    let dir = s.home.join(BIN);
    let dir = dir.parent().unwrap();
    std::fs::create_dir_all(dir).unwrap();
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o500)).unwrap();
    let e = s.err(&["install"], &s.grant("app-a", 1));
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert!(e.contains("There's no room for the merge App"), "{e}");
    assert_eq!(s.exchanges(), 0, "the code is still unused");
    assert!(!s.config_root().exists());
    assert_eq!(
        std::fs::read_dir(dir).unwrap().count(),
        0,
        "no temp file left"
    );
    // The same bytes already there need no room.
    std::fs::copy(env!("CARGO_BIN_EXE_slice-merge"), s.home.join(BIN)).unwrap();
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o500)).unwrap();
    let out = s.run(&["install"], &s.grant("app-a", 1));
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn an_install_that_fails_after_the_exchange_reports_the_app_and_an_upgrade_finishes_it() {
    let s = Server::new(false);
    std::fs::write(s.tools().join("restart-fails"), "").unwrap();
    let (e, stdout) = s.failed(&["install"], &s.grant("app-a", 7));
    assert!(e.contains("Job failed"), "{e}");
    assert_eq!(stdout.lines().count(), 1, "{stdout}");
    assert_eq!(
        serde_json::from_str::<Value>(&stdout).unwrap(),
        json!({"code_spent": true, "app": "app-a", "app_id": 7, "key_saved": true})
    );
    assert_eq!(s.exchanges(), 1);

    // The service file never got written (a full disk before it): upgrade writes and starts it.
    std::fs::remove_file(s.unit("app-a")).unwrap();
    std::fs::remove_file(s.tools().join("restart-fails")).unwrap();
    s.clear_calls();
    let status = s.ok(&["--app", "app-a", "upgrade"], "");
    assert_eq!(status["app"], "app-a");
    assert_eq!(status["service"], json!({"state": "running"}));
    assert!(s.unit("app-a").exists());
    let calls = s.calls();
    if cfg!(target_os = "macos") {
        assert!(
            calls.iter().any(|c| c.starts_with("launchctl bootstrap ")
                && c.contains("dev.slice.merge.app-a.plist")),
            "{calls:?}"
        );
        assert_eq!(status["linger"], Value::Null);
    } else {
        for call in [
            "systemctl --user enable slice-merge-app-a.service",
            "systemctl --user restart slice-merge-app-a.service",
            "loginctl enable-linger",
        ] {
            assert!(calls.iter().any(|c| c == call), "{call} in {calls:?}");
        }
        assert_eq!(status["linger"], true);
    }
    assert_eq!(s.exchanges(), 1, "no code is exchanged");
}

/// The usual way an install fails: its service is written and won't restart. The upgrade that recovers it
/// restarts that service and asks for linger too, so the App keeps running after the user logs out.
#[test]
fn an_upgrade_after_an_install_whose_service_wouldnt_restart_turns_on_linger() {
    let s = Server::new(false);
    std::fs::write(s.tools().join("restart-fails"), "").unwrap();
    let (e, _) = s.failed(&["install"], &s.grant("app-a", 7));
    assert!(e.contains("Job failed"), "{e}");
    assert!(s.unit("app-a").exists());
    assert!(!s.tools().join("lingering").exists());

    std::fs::remove_file(s.tools().join("restart-fails")).unwrap();
    s.clear_calls();
    let status = s.ok(&["--app", "app-a", "upgrade"], "");
    assert_eq!(status["service"], json!({"state": "running"}));
    let calls = s.calls();
    if cfg!(target_os = "macos") {
        assert!(
            calls.iter().any(|c| c.starts_with("launchctl bootstrap ")
                && c.contains("dev.slice.merge.app-a.plist")),
            "{calls:?}"
        );
        assert_eq!(status["linger"], Value::Null);
    } else {
        for call in [
            "systemctl --user restart slice-merge-app-a.service",
            "loginctl enable-linger",
        ] {
            assert!(calls.iter().any(|c| c == call), "{call} in {calls:?}");
        }
        assert_eq!(status["linger"], true);
    }
    assert_eq!(s.exchanges(), 1, "no code is exchanged");
}

#[test]
fn installs_and_upgrades_leave_a_stopped_app_stopped() {
    let s = Server::new(false);
    s.install("app-a", 1);
    s.install("app-b", 2);
    s.run(&["--app", "app-a", "status"], "");
    stopped(&s, "app-a");
    for args in [&["install"][..], &["--app", "app-b", "upgrade"]] {
        std::fs::write(s.home.join(BIN), "the old build").unwrap();
        let upload = s.stage(&"0123456789abcdef".repeat(4));
        s.clear_calls();
        let stdin = if args[0] == "install" {
            s.grant("app-b", 2)
        } else {
            String::new()
        };
        let out = s.run_exe(&upload, args, &stdin);
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let changes = s.changes();
        if cfg!(target_os = "macos") {
            assert!(
                !changes
                    .iter()
                    .any(|c| c.contains("dev.slice.merge.app-a")),
                "stopped app-a stays untouched: {args:?}: {changes:?}"
            );
            assert!(
                changes
                    .iter()
                    .any(|c| c.starts_with("launchctl bootstrap ")
                        && c.contains("dev.slice.merge.app-b.plist")),
                "the App asked for is started: {args:?}: {changes:?}"
            );
        } else {
            assert!(
                changes.contains(&"systemctl --user try-restart slice-merge-app-a.service".into()),
                "{args:?}: {changes:?}"
            );
            assert!(
                !changes
                    .iter()
                    .any(|c| c.ends_with(" restart slice-merge-app-a.service")
                        || c.contains("start slice-merge-app-a") && !c.contains("try-restart")),
                "{args:?}: {changes:?}"
            );
            assert!(
                changes.contains(&"systemctl --user restart slice-merge-app-b.service".into()),
                "the App asked for is started: {changes:?}"
            );
        }
    }
}

#[test]
fn an_upgrade_whose_build_stops_an_app_puts_the_previous_build_back_and_names_it() {
    let s = Server::new(false);
    s.install("app-a", 1);
    s.install("app-b", 2);
    let old = b"the old build".to_vec();
    std::fs::write(s.home.join(BIN), &old).unwrap();
    let prev = s.home.join(".local/share/slice/merge/slice-merge.prev");
    // app-b keeps exiting once it runs the new build.
    s.mark_fail_after_restart("app-b");
    let upload = s.stage(&"fedcba9876543210".repeat(4));
    s.clear_calls();
    let out = s.run_exe(&upload, &["--app", "app-a", "upgrade"], "");
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&out.stderr);
    if cfg!(target_os = "macos") {
        assert_eq!(
            stderr,
            "slice-merge: The new build didn't keep app-b running (it exited with 1), so the previous build is back.\n"
        );
    } else {
        assert_eq!(
            stderr,
            "slice-merge: The new build didn't keep app-b running (it keeps exiting and systemd is restarting it \
             (exit-code)), so the previous build is back.\n"
        );
    }
    assert_eq!(std::fs::read(s.home.join(BIN)).unwrap(), old, "rolled back");
    assert_eq!(mode(&s.home.join(BIN)), 0o700);
    assert_eq!(
        std::fs::read(&prev).unwrap(),
        old,
        "the previous build is kept"
    );
    // The Apps that ran are restarted again on the previous build.
    if cfg!(target_os = "macos") {
        let reloads = s
            .changes()
            .into_iter()
            .filter(|c| {
                c.starts_with("launchctl bootstrap ") && c.contains("dev.slice.merge.app-b.plist")
            })
            .count();
        assert_eq!(reloads, 2, "{:?}", s.calls());
    } else {
        let restarts = s
            .changes()
            .into_iter()
            .filter(|c| c.contains("slice-merge-app-b") && c.contains("restart"))
            .count();
        assert_eq!(restarts, 2, "{:?}", s.calls());
        // The bad build left app-b failed, so the rollback starts it whatever state it is in: a try-restart would leave
        // it down.
        for app in ["app-a", "app-b"] {
            let last = s
                .changes()
                .into_iter()
                .rfind(|c| c.contains(&format!("slice-merge-{app}.service")));
            assert_eq!(
                last,
                Some(format!(
                    "systemctl --user restart slice-merge-{app}.service"
                )),
                "{:?}",
                s.calls()
            );
        }
    }

    // A good build: upgrade succeeds and keeps the build it replaced.
    s.clear_app_state("app-b");
    let upload = s.stage(&"fedcba9876543210".repeat(4));
    let out = s.run_exe(&upload, &["--app", "app-a", "upgrade"], "");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(std::fs::read(&prev).unwrap(), old);
    assert_eq!(
        std::fs::read(s.home.join(BIN)).unwrap(),
        std::fs::read(env!("CARGO_BIN_EXE_slice-merge")).unwrap()
    );
}

#[test]
fn uninstall_stops_the_service_and_moves_the_folder_aside_with_its_key() {
    let s = Server::new(true);
    s.install("app-a", 1);
    s.install("app-b", 2);
    let state = s.state_root().join("slice-merge/apps/app-a");
    s.clear_calls();
    let out = s.run(&["--app", "app-a", "uninstall"], "");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(
        stdout.starts_with("Stopped app-a and moved its folder to ")
            && stdout.trim_end().ends_with("Delete the App on GitHub too."),
        "{stdout}"
    );
    if cfg!(target_os = "macos") {
        assert!(
            s.changes()
                .iter()
                .any(|c| c.starts_with("launchctl bootout gui/")
                    && c.ends_with("/dev.slice.merge.app-a")),
            "{:?}",
            s.changes()
        );
    } else {
        assert_eq!(
            s.changes()[..1],
            ["systemctl --user disable --now slice-merge-app-a.service".to_string()]
        );
    }
    assert!(!s.unit("app-a").exists());
    assert!(!s.app_dir("app-a").exists());
    let removed: Vec<PathBuf> = std::fs::read_dir(s.config_root().join("slice-merge/removed"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    assert_eq!(removed.len(), 1);
    assert!(
        removed[0]
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("app-a-")
    );
    assert_eq!(
        std::fs::read_to_string(removed[0].join("app.pem")).unwrap(),
        KEY,
        "the key is kept"
    );
    assert!(state.exists(), "the state folder stays");
    // The other App is untouched and is now the only one.
    assert!(s.unit("app-b").exists());
    assert_eq!(s.ok(&["status", "--json"], "")["app"], "app-b");
    // Gone already: exit 3, as for any App this server doesn't have.
    assert_eq!(
        s.run(&["--app", "app-a", "uninstall"], "").status.code(),
        Some(3)
    );
}

#[test]
fn uninstall_needs_app_and_a_service_that_wont_stop_keeps_the_folder() {
    let s = Server::new(true);
    s.install("app-a", 1);
    for args in [
        &["uninstall"][..],
        &["--config", "/x", "uninstall"],
        &["--app", "app-a", "uninstall", "now"],
    ] {
        assert!(s.err(args, "").contains("usage"), "{args:?}");
    }
    std::fs::write(s.tools().join("disable-fails"), "").unwrap();
    let e = s.err(&["--app", "app-a", "uninstall"], "");
    assert!(e.contains("Access denied"), "{e}");
    assert!(s.app_dir("app-a").join("app.pem").exists());
    assert!(s.unit("app-a").exists());
    // A broken config is no reason to keep it running.
    std::fs::remove_file(s.tools().join("disable-fails")).unwrap();
    std::fs::write(s.app_dir("app-a").join("config.json"), "garbage").unwrap();
    assert!(s.run(&["--app", "app-a", "uninstall"], "").status.success());
    assert!(!s.app_dir("app-a").exists());
}

/// Marks `app`'s service as stopped for the fake service manager.
fn stopped(s: &Server, app: &str) {
    std::fs::write(
        s.tools().join(format!("show-slice-merge-{app}.service")),
        "ActiveState=inactive\nResult=success\n",
    )
    .unwrap();
    std::fs::write(
        s.tools().join(format!("show-launch-{app}")),
        "\tstate = not running\n\tlast exit code = 0\n",
    )
    .unwrap();
}

#[test]
fn apps_lists_every_app_with_a_config_and_its_id() {
    let s = Server::new(true);
    assert_eq!(s.ok(&["apps"], ""), json!([]), "none yet");
    s.install("app-b", 2);
    s.install("app-a", 1);
    // A folder without a config (an install that stopped before it) and one with a broken config.
    std::fs::create_dir_all(s.app_dir("app-c")).unwrap();
    std::fs::create_dir_all(s.app_dir("app-d")).unwrap();
    std::fs::write(s.app_dir("app-d").join("config.json"), "garbage").unwrap();
    assert_eq!(
        s.ok(&["apps"], ""),
        json!([
            {"app": "app-a", "app_id": 1, "code_fingerprint": code_fingerprint(&code("app-a", 1))},
            {"app": "app-b", "app_id": 2, "code_fingerprint": code_fingerprint(&code("app-b", 2))},
        ])
    );
    for args in [
        &["apps", "--json"][..],
        &["--app", "app-a", "apps"],
        &["--config", "/x", "apps"],
    ] {
        assert!(s.err(args, "").contains("usage"), "{args:?}");
    }
}

#[test]
fn an_install_whose_answer_never_arrives_is_still_listed_by_apps() {
    let s = Server::new(false);
    let grant = s.grant("app-a", 9);
    // A pipe whose reader already closed (what a dropped ssh does to the last line), portable across Linux and macOS.
    let mut child = Command::new(env!("CARGO_BIN_EXE_slice-merge"))
        .arg("install")
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", &s.home)
        .env("SLICE_MERGE_TOOLS", s.tools())
        .env("SLICE_MERGE_API_URL", &s.github.url)
        .env("SLICE_MERGE_WATCH_SECS", "0")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    drop(child.stdout.take());
    child
        .stdin
        .take()
        .unwrap()
        .write_all(grant.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(!out.status.success());
    assert!(s.unit("app-a").exists(), "the App was installed");
    let listed = s.ok(&["apps"], "");
    assert_eq!(listed[0]["app"], "app-a");
    assert_eq!(listed[0]["app_id"], 9);
    assert_eq!(
        listed[0]["code_fingerprint"],
        code_fingerprint(&code("app-a", 9)),
        "{listed}"
    );
    assert_eq!(listed.as_array().unwrap().len(), 1);
}

#[test]
fn an_install_that_fails_before_the_key_is_saved_says_so() {
    let s = Server::new(false);
    // A file where the App's folder must go: the folder can't be made, as on a full disk.
    std::fs::create_dir_all(s.config_root().join("slice-merge/apps")).unwrap();
    std::fs::write(s.app_dir("app-a"), "x").unwrap();
    let (e, stdout) = s.failed(&["install"], &s.grant("app-a", 7));
    assert!(e.contains("app-a"), "{e}");
    assert_eq!(
        serde_json::from_str::<Value>(&stdout).unwrap(),
        json!({"code_spent": true, "app": "app-a", "app_id": 7, "key_saved": false})
    );
    assert_eq!(s.ok(&["apps"], ""), json!([]));
}

#[test]
fn an_upgrade_that_starts_a_stopped_app_on_a_bad_build_puts_the_previous_build_back() {
    let s = Server::new(false);
    s.install("app-a", 1);
    s.install("app-b", 2);
    let old = b"the old build".to_vec();
    std::fs::write(s.home.join(BIN), &old).unwrap();
    stopped(&s, "app-a");
    s.mark_fail_after_restart("app-a");
    let upload = s.stage(&"fedcba9876543210".repeat(4));
    let out = s.run_exe(&upload, &["--app", "app-a", "upgrade"], "");
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("The new build didn't keep app-a running")
            && stderr.contains("previous build is back"),
        "{stderr}"
    );
    assert_eq!(std::fs::read(s.home.join(BIN)).unwrap(), old, "rolled back");
}

#[test]
fn uninstall_of_an_app_whose_folder_is_gone_still_removes_its_service() {
    let s = Server::new(false);
    s.install("app-a", 1);
    std::fs::remove_dir_all(s.app_dir("app-a")).unwrap();
    s.clear_calls();
    let out = s.run(&["--app", "app-a", "uninstall"], "");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!s.unit("app-a").exists());
    if cfg!(target_os = "macos") {
        assert!(
            s.changes()
                .iter()
                .any(|c| c.starts_with("launchctl bootout gui/")
                    && c.ends_with("/dev.slice.merge.app-a")),
            "{:?}",
            s.changes()
        );
    } else {
        assert!(
            s.changes()
                .contains(&"systemctl --user disable --now slice-merge-app-a.service".to_string())
        );
    }
    // A folder with the key but no config (an install that stopped there) is moved aside too.
    std::fs::create_dir_all(s.app_dir("app-b")).unwrap();
    std::fs::write(s.app_dir("app-b").join("app.pem"), KEY).unwrap();
    assert!(s.run(&["--app", "app-b", "uninstall"], "").status.success());
    assert!(!s.app_dir("app-b").exists());
    // Nothing of it here: exit 3.
    assert_eq!(
        s.run(&["--app", "app-a", "uninstall"], "").status.code(),
        Some(3)
    );
}

#[test]
fn apps_lists_the_fingerprint_of_the_code_each_app_was_installed_with() {
    let s = Server::new(false);
    s.install("app-new", 2);
    let fingerprint = code_fingerprint(&code("app-new", 2));
    // Apps an older build installed (no fingerprint file) and fingerprint files a person or a crash left behind.
    let mut cases = vec![
        ("app-old", None, None),
        ("app-empty", Some(String::new()), None),
        (
            "app-padded",
            Some(format!("  {fingerprint}\n")),
            Some(fingerprint.clone()),
        ),
        (
            "app-upper",
            Some(fingerprint.to_uppercase()),
            Some(fingerprint.clone()),
        ),
        ("app-short", Some(fingerprint[1..].to_string()), None),
        ("app-long", Some(format!("{fingerprint}0")), None),
        ("app-not-hex", Some(format!("{}g", &fingerprint[1..])), None),
        (
            "app-two",
            Some(format!("{fingerprint}\n{fingerprint}")),
            None,
        ),
        ("app-huge", Some("a".repeat(1 << 20)), None),
        ("app-code", Some(code("app-code", 9)), None),
    ];
    for (id, (app, file, _)) in cases.iter().enumerate() {
        let dir = s.app_dir(app);
        std::fs::create_dir_all(&dir).unwrap();
        let config = json!({"app_id": id + 10, "key_path": dir.join("app.pem")});
        std::fs::write(dir.join("config.json"), config.to_string()).unwrap();
        if let Some(file) = file {
            std::fs::write(dir.join("installed"), file).unwrap();
        }
    }
    // A folder where the file goes.
    std::fs::create_dir_all(s.app_dir("app-folder").join("installed")).unwrap();
    std::fs::write(
        s.app_dir("app-folder").join("config.json"),
        json!({"app_id": 99, "key_path": "/k.pem"}).to_string(),
    )
    .unwrap();
    cases.push(("app-folder", None, None));
    cases.push(("app-new", None, Some(fingerprint)));
    let listed = s.ok(&["apps"], "");
    assert_eq!(listed.as_array().unwrap().len(), cases.len(), "{listed}");
    for (app, _, expected) in cases {
        let entry = listed
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["app"] == app)
            .unwrap_or_else(|| panic!("{app} in {listed}"));
        assert_eq!(entry["code_fingerprint"], json!(expected), "{app}");
    }
    assert!(!listed.to_string().contains(CODE_MARK), "{listed}");
}

#[test]
fn a_config_install_writes_holds_only_fields_older_builds_accept() {
    // Every field `Config` accepts in the builds before this one (6dfb7f8, `deny_unknown_fields`): a teammate's older
    // slice-merge on the same server must still read this App's config.
    const OLDER: [&str; 8] = [
        "app_id",
        "key_path",
        "state_dir",
        "interval_secs",
        "api_url",
        "jev_key_path",
        "jev_url",
        "webhook",
    ];
    let s = Server::new(false);
    s.install("app-a", 1);
    let config: Value = serde_json::from_str(
        &std::fs::read_to_string(s.app_dir("app-a").join("config.json")).unwrap(),
    )
    .unwrap();
    // Installing again over a config a person extended keeps their fields and adds none.
    let path = s.app_dir("app-a").join("config.json");
    let mut extended = config.clone();
    extended["interval_secs"] = json!(5);
    std::fs::write(&path, extended.to_string()).unwrap();
    s.install("app-a", 1);
    let again: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let keys: Vec<&str> = again
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert!(keys.iter().all(|k| OLDER.contains(k)), "{again}");
    assert_eq!(again["interval_secs"], 5);
}
