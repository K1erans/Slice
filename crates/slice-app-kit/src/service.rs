//! An App's service on this server: a `systemd --user` unit on Linux (`<unit_prefix><app>.service` in
//! `$XDG_CONFIG_HOME/systemd/user`, else `~/.config/systemd/user`), a launchd agent on macOS
//! (`<launchd_prefix><app>` in `~/Library/LaunchAgents`). Both run `$HOME/<bin> --config <app_dir>/config.json run`
//! and restart it when it exits.
//!
//! The service manager is reached through [`Tools`]: the real `systemctl`, `loginctl` and `launchctl` in
//! production, scripts in a temp folder in tests. Tests must never reach the real user manager.

use crate::AppSpec;
use crate::fs::{create_dir, home, replace, uid};
use slice_core::merge_app::{AppName, Service};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

#[cfg(test)]
mod tests;

/// How long a service-manager command may take.
const TIMEOUT: Duration = Duration::from_secs(10);

/// How long an upgrade watches the services it restarted before it trusts the new build.
pub const WATCH: Duration = Duration::from_secs(15);

/// Which user service manager [`Tools`] speaks to. Defaults to [`Manager::native`] (`Launchd` on macOS, `Systemd`
/// elsewhere); tests pass either one explicitly so both managers are exercised on every platform.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Manager {
    Systemd,
    Launchd,
}

impl Manager {
    pub fn native() -> Manager {
        if cfg!(target_os = "macos") {
            Manager::Launchd
        } else {
            Manager::Systemd
        }
    }
}

/// The service-manager programs to run.
#[derive(Clone, Debug)]
pub struct Tools {
    pub manager: Manager,
    pub systemctl: PathBuf,
    pub loginctl: PathBuf,
    pub launchctl: PathBuf,
    /// How long an upgrade watches restarted services ([`WATCH`]; tests use less).
    pub watch: Duration,
}

impl Tools {
    /// `systemctl`, `loginctl` and `launchctl` from `PATH`, or from `$<spec.tools_env>` (falling back to
    /// `$SLICE_APP_TOOLS`) when set, which is how Slice's tests reach a fake service manager over SSH.
    /// `$<spec.watch_env>` (falling back to `$SLICE_APP_WATCH_SECS`) shortens [`WATCH`] for tests.
    pub fn system(spec: &AppSpec) -> Tools {
        // Set but not a folder still wins over PATH: a test with a wrong path must fail, not reach the real manager.
        let dir = std::env::var_os(spec.tools_env)
            .filter(|v| !v.is_empty())
            .or_else(|| std::env::var_os("SLICE_APP_TOOLS").filter(|v| !v.is_empty()))
            .map(PathBuf::from);
        let tool = |name: &str| match &dir {
            Some(dir) => dir.join(name),
            None => PathBuf::from(name),
        };
        let watch = std::env::var(spec.watch_env)
            .ok()
            .filter(|v| !v.trim().is_empty())
            .or_else(|| std::env::var("SLICE_APP_WATCH_SECS").ok())
            .and_then(|v| v.trim().parse().ok())
            .map_or(WATCH, Duration::from_secs);
        Tools {
            manager: Manager::native(),
            systemctl: tool("systemctl"),
            loginctl: tool("loginctl"),
            launchctl: tool("launchctl"),
            watch,
        }
    }
}

/// What `app`'s service runs, with every path absolute.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Job {
    pub app: AppName,
    /// `<spec.bin>` under `$HOME`.
    pub bin: PathBuf,
    /// `<app_dir>/config.json`.
    pub config: PathBuf,
    /// The App's state folder (macOS writes the service's output there).
    pub state_dir: PathBuf,
}

impl Job {
    /// `app`'s job on this server, with its `state_dir`.
    pub fn of(spec: &AppSpec, app: &AppName, state_dir: PathBuf) -> Result<Job, String> {
        let config = crate::paths::app_dir(spec, app).join("config.json");
        Ok(Job {
            app: app.clone(),
            bin: home()?.join(spec.bin),
            state_dir,
            config,
        })
    }

    /// The paths a service file names, checked.
    fn paths(&self) -> Result<[&Path; 3], String> {
        let paths = [
            self.bin.as_path(),
            self.config.as_path(),
            self.state_dir.as_path(),
        ];
        for path in paths {
            holdable(path)?;
        }
        Ok(paths)
    }
}

/// Ok when `path` is absolute UTF-8 with no control character, quote or backslash, so a unit file and a plist can
/// both hold it without guessing at escapes.
pub fn holdable(path: &Path) -> Result<&str, String> {
    let text = path.to_str().filter(|t| t.starts_with('/'));
    match text {
        Some(t) if !t.chars().any(|c| c.is_control() || "\"'\\".contains(c)) => Ok(t),
        _ => Err(format!(
            "The path {} has a character a service file can't hold (a quote, backslash or control character); use a HOME without one.",
            path.display()
        )),
    }
}

/// The unit's file name.
fn unit_name(spec: &AppSpec, app: &AppName) -> String {
    format!("{}{app}.service", spec.unit_prefix)
}

/// The launchd label.
fn label(spec: &AppSpec, app: &AppName) -> String {
    format!("{}{app}", spec.launchd_prefix)
}

/// Where `app`'s unit or agent lives for `manager`.
fn service_file(spec: &AppSpec, app: &AppName, manager: Manager) -> Result<PathBuf, String> {
    if manager == Manager::Launchd {
        return Ok(home()?
            .join("Library/LaunchAgents")
            .join(format!("{}.plist", label(spec, app))));
    }
    let dir = match std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        Some(dir) => PathBuf::from(dir),
        None => home()?.join(".config"),
    };
    Ok(dir.join("systemd/user").join(unit_name(spec, app)))
}

/// The systemd unit for `job`. Paths are quoted, with `%` and `$` doubled so systemd takes them literally.
pub fn unit(spec: &AppSpec, job: &Job) -> Result<String, String> {
    let [bin, config, _] = job.paths()?;
    let quote = |p: &Path| {
        format!(
            "\"{}\"",
            p.to_string_lossy().replace('%', "%%").replace('$', "$$")
        )
    };
    let sub = if spec.subcommand.is_empty() {
        String::new()
    } else {
        format!(" {}", spec.subcommand)
    };
    Ok(format!(
        "[Unit]\nDescription={desc} {app}\n\n[Service]\nExecStart={}{sub} --config {} run\nRestart=always\nRestartSec=10\n\n[Install]\nWantedBy=default.target\n",
        quote(bin),
        quote(config),
        desc = spec.unit_description,
        app = job.app,
    ))
}

/// The launchd agent for `job`.
pub fn plist(spec: &AppSpec, job: &Job) -> Result<String, String> {
    let [bin, config, state_dir] = job.paths()?;
    let xml = |p: &Path| {
        p.to_string_lossy()
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    };
    let log = xml(&state_dir.join("service.log"));
    let sub = if spec.subcommand.is_empty() {
        String::new()
    } else {
        format!("\n    <string>{}</string>", spec.subcommand)
    };
    Ok(format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>{label}</string>
  <key>ProgramArguments</key>
  <array>
    <string>{bin}</string>{sub}
    <string>--config</string>
    <string>{config}</string>
    <string>run</string>
  </array>
  <key>RunAtLoad</key>
  <true/>
  <key>KeepAlive</key>
  <true/>
  <key>StandardOutPath</key>
  <string>{log}</string>
  <key>StandardErrorPath</key>
  <string>{log}</string>
</dict>
</plist>
"#,
        label = label(spec, &job.app),
        bin = xml(bin),
        config = xml(config),
    ))
}

/// Whether `app`'s installed unit or agent still points at `spec.legacy_bin` (before unified `slice-app` migration).
pub fn needs_migration(spec: &AppSpec, app: &AppName, tools: &Tools) -> bool {
    if spec.legacy_bin.is_empty() || spec.legacy_bin == spec.bin {
        return false;
    }
    let Ok(path) = service_file(spec, app, tools.manager) else {
        return false;
    };
    let Ok(text) = std::fs::read_to_string(&path) else {
        return false;
    };
    text.contains(spec.legacy_bin) && !text.contains(spec.bin)
}

/// Rewrites `app`'s existing unit or agent to run `slice-app <subcommand>`, returning its previous bytes for rollback.
/// Does not start or restart the service; on Linux call [`daemon_reload`] after rewriting all migrated units.
pub fn rewrite_file(
    spec: &AppSpec,
    app: &AppName,
    state_dir: PathBuf,
    tools: &Tools,
) -> Result<Vec<u8>, String> {
    let job = Job::of(spec, app, state_dir)?;
    let path = service_file(spec, app, tools.manager)?;
    let previous = std::fs::read(&path)
        .map_err(|e| format!("Can't read the service file {}: {e}", path.display()))?;
    let text = match tools.manager {
        Manager::Launchd => plist(spec, &job)?,
        Manager::Systemd => unit(spec, &job)?,
    };
    let dir = path.parent().expect("a service file has a folder");
    create_dir(dir)
        .and_then(|()| replace(&path, text.as_bytes()))
        .map_err(|e| format!("Can't write the service file {}: {e}", path.display()))?;
    Ok(previous)
}

/// Restores `app`'s unit or agent file to `bytes` (used when rolling back a failed migration).
pub fn restore_file(
    spec: &AppSpec,
    app: &AppName,
    bytes: &[u8],
    tools: &Tools,
) -> Result<(), String> {
    let path = service_file(spec, app, tools.manager)?;
    let dir = path.parent().expect("a service file has a folder");
    create_dir(dir)
        .and_then(|()| replace(&path, bytes))
        .map_err(|e| format!("Can't restore the service file {}: {e}", path.display()))
}

/// Reloads `systemd --user` unit definitions after rewriting unit files (no-op on launchd).
pub fn daemon_reload(tools: &Tools) -> Result<(), String> {
    if tools.manager == Manager::Launchd {
        return Ok(());
    }
    call(&tools.systemctl, &["--user", "daemon-reload"], TIMEOUT)?.ok()
}

/// Writes `app`'s unit or agent, then enables and (re)starts it.
pub fn start(spec: &AppSpec, app: &AppName, state_dir: PathBuf, tools: &Tools) -> Result<(), String> {
    let job = Job::of(spec, app, state_dir)?;
    let path = service_file(spec, app, tools.manager)?;
    let text = match tools.manager {
        Manager::Launchd => plist(spec, &job)?,
        Manager::Systemd => unit(spec, &job)?,
    };
    let dir = path.parent().expect("a service file has a folder");
    create_dir(dir)
        .and_then(|()| replace(&path, text.as_bytes()))
        .map_err(|e| format!("Can't write the service file {}: {e}", path.display()))?;
    if tools.manager == Manager::Launchd {
        return load(spec, app, &path, tools);
    }
    let unit = unit_name(spec, app);
    for args in [
        &["--user", "daemon-reload"][..],
        &["--user", "enable", &unit],
        // Restart, not start, so an upgrade takes effect.
        &["--user", "restart", &unit],
    ] {
        call(&tools.systemctl, args, TIMEOUT)?.ok()?;
    }
    Ok(())
}

/// Restarts `app`'s service if it is installed, starting it when it was stopped: the App an install or upgrade was
/// asked for.
pub fn restart(spec: &AppSpec, app: &AppName, tools: &Tools) -> Result<(), String> {
    let path = service_file(spec, app, tools.manager)?;
    if !path.exists() {
        return Ok(());
    }
    if tools.manager == Manager::Launchd {
        return load(spec, app, &path, tools);
    }
    call(
        &tools.systemctl,
        &["--user", "restart", &unit_name(spec, app)],
        TIMEOUT,
    )?
    .ok()
}

/// Restarts `app`'s service only if it is running, so a new binary reaches it and a stopped App stays stopped:
/// `systemctl --user try-restart`, or on macOS a reload only when `launchctl print` shows the agent running.
pub fn try_restart(spec: &AppSpec, app: &AppName, tools: &Tools) -> Result<(), String> {
    let path = service_file(spec, app, tools.manager)?;
    if !path.exists() {
        return Ok(());
    }
    if tools.manager == Manager::Launchd {
        let target = format!("gui/{}/{}", uid(), label(spec, app));
        let ran = call(&tools.launchctl, &["print", &target], TIMEOUT)?;
        if ran.success && from_launchctl(&ran.stdout) == Service::Running {
            return load(spec, app, &path, tools);
        }
        return Ok(());
    }
    call(
        &tools.systemctl,
        &["--user", "try-restart", &unit_name(spec, app)],
        TIMEOUT,
    )?
    .ok()
}

/// Whether the service manager answers this user (`systemctl --user show-environment`, which needs the user's
/// manager and bus; `launchctl print gui/<uid>` on macOS). Install asks before GitHub's code is spent.
pub fn answers(spec: &AppSpec, tools: &Tools) -> Result<(), String> {
    let ran = match tools.manager {
        Manager::Launchd => call(
            &tools.launchctl,
            &["print", &format!("gui/{}", uid())],
            TIMEOUT,
        ),
        Manager::Systemd => call(&tools.systemctl, &["--user", "show-environment"], TIMEOUT),
    };
    ran.and_then(Ran::ok).map_err(|e| {
        format!(
            "This server's service manager doesn't answer, so the {} couldn't run as a service: {}",
            spec.label,
            e.trim_end_matches('.')
        ) + "."
    })
}

/// Stops and disables `app`'s service and deletes its unit or agent file. Not installed: nothing to do. When the
/// service won't stop, the file stays and that is the error.
pub fn remove(spec: &AppSpec, app: &AppName, tools: &Tools) -> Result<(), String> {
    let path = service_file(spec, app, tools.manager)?;
    if !path.exists() {
        return Ok(());
    }
    if tools.manager == Manager::Launchd {
        let target = format!("gui/{}/{}", uid(), label(spec, app));
        booted_out(
            call(&tools.launchctl, &["bootout", &target], TIMEOUT),
            || call(&tools.launchctl, &["print", &target], TIMEOUT),
        )?;
    } else {
        call(
            &tools.systemctl,
            &["--user", "disable", "--now", &unit_name(spec, app)],
            TIMEOUT,
        )?
        .ok()?;
    }
    std::fs::remove_file(&path)
        .map_err(|e| format!("Can't delete the service file {}: {e}", path.display()))?;
    if tools.manager == Manager::Systemd {
        let _ = call(&tools.systemctl, &["--user", "daemon-reload"], TIMEOUT);
    }
    Ok(())
}

/// Whether a `launchctl bootout` that ended as `bootout` left the agent unloaded: it succeeded, or it failed and
/// `print` (`launchctl print gui/<uid>/<label>`, which fails for an agent that isn't loaded) finds nothing loaded.
/// Otherwise the bootout's error: the agent may still run.
pub(crate) fn booted_out(
    bootout: Result<Ran, String>,
    print: impl FnOnce() -> Result<Ran, String>,
) -> Result<(), String> {
    let error = match bootout.and_then(Ran::ok) {
        Ok(()) => return Ok(()),
        Err(e) => e,
    };
    match print() {
        Ok(ran) if !ran.success => Ok(()),
        _ => Err(error),
    }
}

/// Whether `app` has a unit or agent file on this server.
pub fn installed(spec: &AppSpec, app: &AppName) -> bool {
    service_file(spec, app, Manager::native()).is_ok_and(|path| path.exists())
}

/// Unloads `app`'s agent if loaded, then loads the plist at `path`: `bootout`/`bootstrap`, else the older
/// `unload`/`load -w`.
fn load(spec: &AppSpec, app: &AppName, path: &Path, tools: &Tools) -> Result<(), String> {
    let domain = format!("gui/{}", uid());
    let plist = path.to_string_lossy();
    // Not loaded yet is fine.
    let _ = call(
        &tools.launchctl,
        &["bootout", &format!("{domain}/{}", label(spec, app))],
        TIMEOUT,
    );
    let bootstrap =
        call(&tools.launchctl, &["bootstrap", &domain, &plist], TIMEOUT).and_then(Ran::ok);
    if bootstrap.is_ok() {
        return Ok(());
    }
    let _ = call(&tools.launchctl, &["unload", &plist], TIMEOUT);
    call(&tools.launchctl, &["load", "-w", &plist], TIMEOUT)?
        .ok()
        .map_err(|e| bootstrap.err().unwrap_or(e))
}

/// Whether `app`'s service runs, as the service manager says.
pub fn state(spec: &AppSpec, app: &AppName, tools: &Tools) -> Service {
    let unknown = |detail: String| Service::Unknown { detail };
    match service_file(spec, app, tools.manager) {
        Ok(path) if !path.exists() => Service::NotInstalled,
        Ok(_) if tools.manager == Manager::Launchd => {
            let target = format!("gui/{}/{}", uid(), label(spec, app));
            match call(&tools.launchctl, &["print", &target], TIMEOUT) {
                // `print` fails when the agent isn't loaded.
                Ok(ran) if !ran.success => Service::Stopped,
                Ok(ran) => from_launchctl(&ran.stdout),
                Err(e) => unknown(e),
            }
        }
        Ok(_) => {
            let args = [
                "--user",
                "show",
                &unit_name(spec, app),
                "-p",
                "ActiveState,Result",
            ];
            match call(&tools.systemctl, &args, TIMEOUT).and_then(|ran| {
                let stdout = ran.stdout.clone();
                ran.ok().map(|()| stdout)
            }) {
                Ok(stdout) => from_systemctl(&stdout),
                Err(e) => unknown(e),
            }
        }
        Err(e) => unknown(e),
    }
}

/// `systemctl show -p ActiveState,Result` -> [`Service`]. A unit restarting after a failure counts as failed.
pub(crate) fn from_systemctl(show: &str) -> Service {
    let field = |name: &str| {
        show.lines()
            .find_map(|l| l.trim().strip_prefix(name)?.strip_prefix('='))
            .unwrap_or_default()
    };
    let result = field("Result");
    let failed = |what: &str| Service::Failed {
        detail: format!("{what} ({result})"),
    };
    match (field("ActiveState"), result) {
        ("active" | "reloading" | "refreshing", _) | ("activating", "success" | "") => {
            Service::Running
        }
        ("activating", _) => failed("it keeps exiting and systemd is restarting it"),
        ("failed", _) => failed("systemd gave up on it"),
        ("inactive" | "deactivating", _) => Service::Stopped,
        (other, _) => Service::Unknown {
            detail: format!("systemd says its state is {other:?}"),
        },
    }
}

/// `launchctl print gui/<uid>/<label>` of a loaded agent -> [`Service`].
pub(crate) fn from_launchctl(print: &str) -> Service {
    let field = |name: &str| {
        print.lines().find_map(|l| {
            let (key, value) = l.split_once('=')?;
            (key.trim() == name).then(|| value.trim())
        })
    };
    if field("state") == Some("running") {
        return Service::Running;
    }
    match field("last exit code") {
        Some(code) if code != "0" && !code.starts_with("(never") => Service::Failed {
            detail: format!("it exited with {code}"),
        },
        _ => Service::Stopped,
    }
}

/// Linux: whether systemd keeps this user's services running after they log out (`loginctl show-user`). `None` on
/// macOS or when `loginctl` can't say.
pub fn lingers(tools: &Tools) -> Option<bool> {
    if tools.manager == Manager::Launchd {
        return None;
    }
    let ran = call(
        &tools.loginctl,
        &["show-user", &uid().to_string(), "-p", "Linger"],
        TIMEOUT,
    )
    .ok()?;
    ran.success.then(|| ran.stdout.trim() == "Linger=yes")
}

/// Linux: turns linger on (`loginctl enable-linger`, which needs no password on most systems) unless it is on, and
/// returns whether it is on now, as [`lingers`].
pub fn enable_linger(tools: &Tools) -> Option<bool> {
    match lingers(tools) {
        Some(false) => {
            let _ = call(&tools.loginctl, &["enable-linger"], TIMEOUT);
            lingers(tools)
        }
        on => on,
    }
}

/// A finished tool command.
#[derive(Debug)]
pub(crate) struct Ran {
    /// What ran, for messages: `systemctl --user restart x.service`.
    pub what: String,
    pub success: bool,
    pub stdout: String,
    pub stderr: String,
}

impl Ran {
    /// Ok when it succeeded, else one sentence with its last line of error output.
    pub fn ok(self) -> Result<(), String> {
        if self.success {
            return Ok(());
        }
        let said = self
            .stderr
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("no reason given");
        Err(format!("{} failed: {}", self.what, said.trim()))
    }
}

/// Runs `tool` with `args`, stdin closed, for at most `timeout`. `Err` when it can't run or doesn't exit in time.
/// Output that a child the tool left behind still holds open isn't waited for past `timeout`.
pub(crate) fn call(tool: &Path, args: &[&str], timeout: Duration) -> Result<Ran, String> {
    let name = tool
        .file_name()
        .unwrap_or(tool.as_os_str())
        .to_string_lossy();
    let what = format!("{name} {}", args.join(" "));
    let deadline = Instant::now() + timeout;
    let mut child = Command::new(tool)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Can't run {name}: {e}"))?;
    let (closed, all_closed) = mpsc::channel();
    let drain = |pipe: Option<Box<dyn Read + Send>>| {
        let bytes = Arc::new(Mutex::new(Vec::new()));
        let (sink, closed) = (bytes.clone(), closed.clone());
        std::thread::spawn(move || {
            let mut chunk = [0u8; 4096];
            if let Some(mut pipe) = pipe {
                loop {
                    match pipe.read(&mut chunk) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => lock(&sink).extend_from_slice(&chunk[..n]),
                    }
                }
            }
            let _ = closed.send(());
        });
        bytes
    };
    let stdout = drain(
        child
            .stdout
            .take()
            .map(|p| Box::new(p) as Box<dyn Read + Send>),
    );
    let stderr = drain(
        child
            .stderr
            .take()
            .map(|p| Box::new(p) as Box<dyn Read + Send>),
    );
    drop(closed);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(10)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!(
                    "{what} didn't finish within {} s.",
                    timeout.as_secs_f32()
                ));
            }
            Err(e) => return Err(format!("Can't run {name}: {e}")),
        }
    };
    // Both pipes closed, or the time is up: a background child of the tool may hold them open for good.
    for _ in 0..2 {
        let left = deadline.saturating_duration_since(Instant::now());
        if all_closed.recv_timeout(left).is_err() {
            break;
        }
    }
    let text = |bytes: &Mutex<Vec<u8>>| String::from_utf8_lossy(&lock(bytes)).into_owned();
    Ok(Ran {
        what,
        success: status.success(),
        stdout: text(&stdout),
        stderr: text(&stderr),
    })
}

fn lock(bytes: &Mutex<Vec<u8>>) -> std::sync::MutexGuard<'_, Vec<u8>> {
    bytes.lock().unwrap_or_else(|e| e.into_inner())
}
