//! `<program> install`, `<program> upgrade`, `<program> uninstall` and `<program> apps`, shared by Slice's
//! self-hosted GitHub Apps.
//!
//! `install` reads a [`Grant`] as JSON on stdin, exchanges its one-time code with GitHub for the new App and its key
//! (`setup::exchange`), so the key never passes through the laptop, and installs or upgrades that App on
//! this server:
//!
//! 0. deletes temp files a killed install left in the App's folder (one could hold the key);
//! 1. writes `<app_dir>/app.pem` (and `webhook-secret` when given) 0600, in a folder created 0700;
//! 2. writes `<app_dir>/installed` with the fingerprint of the code it exchanged, then `<app_dir>/config.json` with
//!    `app_id`, `key_path` and an absolute `state_dir`, keeping any other field a person added by hand;
//! 3. copies this executable to `$HOME/<spec.bin>` (temp file + rename, 0700) when its bytes differ, then deletes
//!    the staging folders under `$HOME/<spec.staging>`;
//! 4. writes and (re)starts the App's service ([`crate::service`]), restarting every other running App's service on
//!    this server too when the binary changed, and asks for linger on Linux;
//! 5. returns [`crate::status::read_with`] for the App.

use crate::AppSpec;
use crate::fs::{create_dir, home, own, replace};
use crate::paths;
use crate::service::{self, Tools};
use serde_json::{Map, Value, json};
use slice_core::fingerprint::code_fingerprint;
use slice_core::merge_app::{AppName, Build, Bundle, Grant, Service, Status};
use std::fs;
use std::io::{self, Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

#[cfg(test)]
mod tests;

/// The most stdin `run` reads: a grant is well under a kilobyte.
const MAX_GRANT: usize = 1 << 20;

/// The minimal fields [`install`] and [`upgrade`] need from a parsed App config.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigMeta {
    pub app_id: u64,
    pub state_dir: PathBuf,
    pub interval_secs: u64,
}

/// Why [`run`] failed: one sentence for Slice to show, and what became of the code.
#[derive(Debug, PartialEq, Eq)]
pub struct Failure {
    /// The sentence Slice shows under Setup stopped.
    pub error: String,
    /// GitHub took the code, so Slice can't try it again.
    pub code_spent: bool,
    /// The App GitHub made (name and ID), when the install failed after the exchange: it exists on GitHub and its
    /// folder may be here, so Slice remembers it.
    pub app: Option<(AppName, u64)>,
    /// The App's key and config are on this server (`app.pem` and `config.json`), so an upgrade can finish the
    /// install. False when the install stopped before them: the key is lost and the App must be deleted on GitHub.
    pub key_saved: bool,
}

impl Failure {
    fn before_the_exchange(error: String) -> Failure {
        Failure {
            error,
            code_spent: false,
            app: None,
            key_saved: false,
        }
    }

    /// The JSON line `install` prints on stdout when it fails with the code spent: `{"code_spent":true}`, with
    /// `"app"`, `"app_id"` and `"key_saved"` when GitHub made the App. `None` when the code is still usable (nothing
    /// printed).
    pub fn report(&self) -> Option<String> {
        if !self.code_spent {
            return None;
        }
        let mut report = json!({ "code_spent": true });
        if let Some((app, id)) = &self.app {
            report["app"] = json!(app.as_str());
            report["app_id"] = json!(id);
            report["key_saved"] = json!(self.key_saved);
        }
        Some(report.to_string())
    }
}

/// Reads a [`Grant`] from `stdin`, exchanges its code for the App and installs it. Whatever happens, the staging
/// folders are gone afterwards.
pub fn run(
    spec: &AppSpec,
    stdin: impl Read,
    validate_config: impl Fn(&str) -> Result<ConfigMeta, String>,
    version: &str,
    build: Option<Build>,
) -> Result<Status, Failure> {
    let tools = Tools::system(spec);
    let result = read_grant(stdin)
        .and_then(|grant| {
            // Refusals that don't depend on the App's name come first, while the code is still unused.
            preflight(spec, &tools)?;
            Ok(grant)
        })
        .map_err(Failure::before_the_exchange)
        .and_then(|grant| {
            let created = crate::setup::exchange(spec, grant.code.expose(), spec.setup_again)
                .map_err(|e| Failure {
                    error: e.error,
                    code_spent: e.spent,
                    app: None,
                    key_saved: false,
                })?;
            let bundle = created.bundle();
            install(
                spec,
                &bundle,
                grant.code.expose(),
                &tools,
                &validate_config,
                version,
                build,
            )
            .map_err(|error| Failure {
                error,
                code_spent: true,
                key_saved: key_saved(spec, &bundle.app),
                app: Some((bundle.app.clone(), bundle.app_id)),
            })
        });
    if result.is_err()
        && let Ok(home) = home()
    {
        clear_staging(&home.join(spec.staging), spec.program);
    }
    result
}

/// Whether `app`'s key and config are in its folder, so `upgrade` can finish its install.
fn key_saved(spec: &AppSpec, app: &AppName) -> bool {
    let dir = paths::app_dir(spec, app);
    ["app.pem", "config.json"]
        .iter()
        .all(|file| dir.join(file).is_file())
}

/// Reads and parses the grant on `stdin`, then zeroes what it read. The error says where it's wrong but never quotes
/// it: a misplaced field may hold the code.
pub(crate) fn read_grant(stdin: impl Read) -> Result<Grant, String> {
    // Room for the most `take` lets through, so the buffer never moves and leaves a copy behind.
    let mut bytes = Vec::with_capacity(MAX_GRANT + 1);
    let read = stdin.take(MAX_GRANT as u64 + 1).read_to_end(&mut bytes);
    let grant = match read {
        Err(e) => Err(format!("Can't read the setup data on stdin: {e}")),
        Ok(_) if bytes.len() > MAX_GRANT => Err("The setup data on stdin is too big.".into()),
        Ok(_) => serde_json::from_slice::<Grant>(&bytes).map_err(|e| {
            if e.is_eof() {
                "The setup data from Slice didn't arrive whole.".to_string()
            } else {
                format!(
                    "The setup data from Slice is invalid (line {}, column {}).",
                    e.line(),
                    e.column()
                )
            }
        }),
    };
    bytes.fill(0);
    grant
}

/// The checks [`install`] makes that don't need the App's name: the home, the paths of the binary, the config root
/// and the state folder, that the service manager answers, and that there is room for the binary. `run` and `setup`
/// make them before GitHub's code is spent.
pub(crate) fn preflight(spec: &AppSpec, tools: &Tools) -> Result<(), String> {
    let bin = home()?.join(spec.bin);
    let root = paths::root(spec);
    for path in [&bin, &root, &paths::default_state_dir(spec)] {
        service::holdable(path)?;
    }
    for path in [&root, &root.join("apps"), &bin] {
        own(path)?;
    }
    service::answers(spec, tools)?;
    room_for(spec, &current_exe()?, &bin)
}

/// Ok when `bin` already holds `exe`'s bytes, or a file of their size can be written beside it (then deleted).
fn room_for(spec: &AppSpec, exe: &Path, bin: &Path) -> Result<(), String> {
    let new = fs::read(exe)
        .map_err(|e| format!("Can't read this program's file {}: {e}", exe.display()))?;
    if fs::read(bin).is_ok_and(|old| old == new) {
        return Ok(());
    }
    let dir = bin.parent().expect("BIN has a folder");
    let tmp = temp_path(bin);
    let result = create_dir(dir).and_then(|()| {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o700)
            .open(&tmp)?;
        file.write_all(&new)?;
        file.sync_all()
    });
    let _ = fs::remove_file(&tmp);
    result.map_err(|e| {
        format!(
            "There's no room for the {} in {} ({e}). Free some space there, then try again.",
            spec.label,
            dir.display()
        )
    })
}

/// Installs `bundle`, which GitHub gave for `code`, using `tools` for the service manager (tests pass fakes).
pub fn install(
    spec: &AppSpec,
    bundle: &Bundle,
    code: &str,
    tools: &Tools,
    validate_config: &impl Fn(&str) -> Result<ConfigMeta, String>,
    version: &str,
    build: Option<Build>,
) -> Result<Status, String> {
    let app = &bundle.app;
    if !bundle.key.expose().trim_start().starts_with("-----BEGIN ") {
        return Err("The App's key isn't a PEM private key.".into());
    }
    let home = home()?;
    let dir = paths::app_dir(spec, app);
    let state_dir = paths::app_state_dir(spec, app);
    let bin = home.join(spec.bin);
    for path in [&dir, &state_dir, &bin] {
        service::holdable(path)?;
    }
    let key_path = dir.join("app.pem");
    let config_path = dir.join("config.json");
    let secret_path = dir.join("webhook-secret");
    let installed_path = dir.join(INSTALLED);
    // Every check before the first write, so a refusal leaves the server as it was.
    for path in [
        &dir,
        &key_path,
        &config_path,
        &secret_path,
        &installed_path,
        &bin,
    ] {
        own(path)?;
    }
    let config = merge_config(
        read_config(&config_path)?,
        bundle.app_id,
        &key_path,
        &state_dir,
    );
    let text = serde_json::to_string_pretty(&config).map_err(|e| e.to_string())?;
    let parsed = validate_config(&text)
        .map_err(|e| format!("The config file {} is invalid: {e}", config_path.display()))?;

    private_dir(&dir)?;
    clear_temp_files(&dir);
    write(&key_path, bundle.key.expose())?;
    if let Some(secret) = bundle
        .webhook_secret
        .as_ref()
        .filter(|s| !s.expose().is_empty())
    {
        write(&secret_path, secret.expose())?;
    }
    // Before the config: an App `listed` shows (it has a config) that this build installed has its fingerprint.
    write(&installed_path, &code_fingerprint(code))?;
    write(&config_path, &text)?;
    create_dir(&state_dir)
        .map_err(|e| format!("Can't create the state folder {}: {e}", state_dir.display()))?;

    let changed = copy_binary(spec, &current_exe()?, &bin)?;
    clear_staging(&home.join(spec.staging), spec.program);

    service::start(spec, app, parsed.state_dir.clone(), tools)?;
    if changed {
        for other in paths::apps(spec).iter().filter(|other| *other != app) {
            // This App is installed; another App that won't restart keeps its old build until it does.
            if let Err(e) = service::try_restart(spec, other, tools) {
                eprintln!("{}: {e}", spec.program);
            }
        }
    }
    service::enable_linger(tools);
    Ok(crate::status::read_with(
        spec,
        parsed.app_id,
        &parsed.state_dir,
        parsed.interval_secs,
        version,
        build,
        crate::now(),
        tools,
    ))
}

/// Installs this program as the server's binary when its bytes differ (keeping the one it replaces as
/// `<spec.prev_bin>`), deletes the staging folders, restarts services, watches them for `tools.watch` (rolling back
/// on failure), and returns the App's status.
pub fn upgrade(
    spec: &AppSpec,
    app: Option<&AppName>,
    config: Result<ConfigMeta, String>,
    version: &str,
    build: Option<Build>,
    tools: &Tools,
) -> Result<Status, String> {
    let home = home()?;
    let bin = home.join(spec.bin);
    let apps = paths::apps(spec);
    // What ran on the old build, read before anything changes: only those can show the new build is bad.
    let running: Vec<AppName> = apps
        .iter()
        .filter(|a| service::state(spec, a, tools) == Service::Running)
        .cloned()
        .collect();
    let changed = service::holdable(&bin).and_then(|_| copy_binary(spec, &current_exe()?, &bin));
    clear_staging(&home.join(spec.staging), spec.program);
    let changed = changed?;
    let this = app
        .cloned()
        .or_else(|| config.as_ref().ok().map(|c| paths::app_of(spec, &c.state_dir)));
    let mut failed = None;
    // The App asked for is started even when it was stopped, so the new build must keep it running too.
    let mut watched = running.clone();
    for app in &apps {
        let asked = this.as_ref() == Some(app);
        let restarted = if asked && config.is_ok() && !service::installed(spec, app) {
            // An install that stopped before its service: this finishes it.
            let state_dir = config
                .as_ref()
                .map(|c| c.state_dir.clone())
                .unwrap_or_else(|_| paths::app_state_dir(spec, app));
            service::start(spec, app, state_dir, tools)
        } else if asked {
            service::restart(spec, app, tools)
        } else if changed {
            service::try_restart(spec, app, tools)
        } else {
            continue;
        };
        match restarted {
            Err(e) if asked => failed = Some(e),
            Err(e) => eprintln!("{}: {e}", spec.program),
            Ok(()) if asked => {
                // An install that stopped before asking for linger, with or without its service, is finished here.
                service::enable_linger(tools);
                if !watched.contains(app) {
                    watched.push(app.clone());
                }
            }
            Ok(()) => {}
        }
    }
    if changed && let Err((app, why)) = watch(spec, &watched, tools) {
        return Err(match restore_previous(spec, &bin) {
            Ok(()) => {
                // Each ran before or was asked for, and the bad build may have stopped it: start it whatever its state.
                for app in &watched {
                    if let Err(e) = service::restart(spec, app, tools) {
                        eprintln!("{}: {e}", spec.program);
                    }
                }
                format!(
                    "The new build didn't keep {app} running ({why}), so the previous build is back."
                )
            }
            Err(e) => format!(
                "The new build didn't keep {app} running ({why}), and the previous build couldn't be put back: {e}"
            ),
        });
    }
    let installed = if changed {
        "The new build is installed. "
    } else {
        ""
    };
    let restart = failed
        .zip(this)
        .map(|(e, this)| format!("{this}'s service didn't restart: {e}"));
    match (config, restart) {
        (Err(e), Some(restart)) => Err(format!(
            "{installed}{}. {restart}",
            e.trim_end().trim_end_matches('.')
        )),
        (Err(e), None) => Err(format!("{installed}{e}")),
        (Ok(_), Some(restart)) => Err(format!("{installed}{restart}")),
        (Ok(config), None) => Ok(crate::status::read_with(
            spec,
            config.app_id,
            &config.state_dir,
            config.interval_secs,
            version,
            build,
            crate::now(),
            tools,
        )),
    }
}

/// Watches `apps`' services for `tools.watch`, looking about every second: the first that stopped or keeps
/// restarting, and why. A state the service manager can't tell isn't held against the build.
fn watch(spec: &AppSpec, apps: &[AppName], tools: &Tools) -> Result<(), (AppName, String)> {
    let deadline = Instant::now() + tools.watch;
    loop {
        for app in apps {
            match service::state(spec, app, tools) {
                Service::Failed { detail } => return Err((app.clone(), detail)),
                Service::Stopped => return Err((app.clone(), "it stopped".into())),
                Service::NotInstalled => {
                    return Err((app.clone(), "its service is gone".into()));
                }
                Service::Running | Service::Unknown { .. } => {}
            }
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Ok(());
        }
        std::thread::sleep(left.min(Duration::from_secs(1)));
    }
}

/// Stops `app` and takes it off this server: [`service::remove`], then moves its folder (key, config and webhook
/// secret) aside to `<config root>/removed/<app>-<unix time>`. Nothing is deleted; its state folder stays.
pub fn uninstall(spec: &AppSpec, app: &AppName, tools: &Tools) -> Result<Option<PathBuf>, String> {
    let dir = paths::app_dir(spec, app);
    own(&dir)?;
    service::remove(spec, app, tools)?;
    if fs::symlink_metadata(&dir).is_err() {
        return Ok(None);
    }
    let removed = paths::root(spec).join("removed");
    private_dir(&removed)?;
    let now = crate::now();
    let mut aside = removed.join(format!("{app}-{now}"));
    for n in 2.. {
        if fs::symlink_metadata(&aside).is_err() {
            break;
        }
        aside = removed.join(format!("{app}-{now}-{n}"));
    }
    fs::rename(&dir, &aside).map_err(|e| {
        format!(
            "{app}'s service is stopped, but its folder {} couldn't be moved aside: {e}",
            dir.display()
        )
    })?;
    Ok(Some(aside))
}

/// The file in an App's folder that holds the fingerprint of the code `install` exchanged for it.
const INSTALLED: &str = "installed";

/// An App installed here, as `<program> apps` lists it.
#[derive(Debug, PartialEq, Eq)]
pub struct Listed {
    pub app: AppName,
    /// Its GitHub App ID.
    pub app_id: u64,
    /// The fingerprint of the code `install` exchanged for it, in lowercase hex.
    pub code_fingerprint: Option<String>,
}

/// The Apps installed here: every App folder whose config holds an `app_id`, sorted by name.
pub fn listed(spec: &AppSpec) -> Vec<Listed> {
    paths::apps(spec)
        .into_iter()
        .filter_map(|app| {
            let dir = paths::app_dir(spec, &app);
            let app_id = read_config(&dir.join("config.json"))
                .ok()?
                .get("app_id")?
                .as_u64()?;
            Some(Listed {
                code_fingerprint: read_fingerprint(&dir.join(INSTALLED)),
                app,
                app_id,
            })
        })
        .collect()
}

/// The fingerprint in the file at `path`: 64 hex digits, spaces and newlines around them allowed.
fn read_fingerprint(path: &Path) -> Option<String> {
    let mut text = String::new();
    fs::File::open(path)
        .ok()?
        .take(256)
        .read_to_string(&mut text)
        .ok()?;
    let text = text.trim();
    (text.len() == 64 && text.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| text.to_ascii_lowercase())
}

/// This program's file.
fn current_exe() -> Result<PathBuf, String> {
    std::env::current_exe().map_err(|e| format!("Can't find this program's file: {e}"))
}

/// The config file at `path` as a JSON object; empty when it doesn't exist yet.
fn read_config(path: &Path) -> Result<Map<String, Value>, String> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Map::new()),
        Err(e) => {
            return Err(format!(
                "Can't read the config file {}: {e}",
                path.display()
            ));
        }
    };
    match serde_json::from_str(text.strip_prefix('\u{feff}').unwrap_or(&text)) {
        Ok(Value::Object(map)) => Ok(map),
        _ => Err(format!(
            "The config file {} isn't a JSON object; fix or delete it and install again.",
            path.display()
        )),
    }
}

/// `existing` with `install`'s fields set; every field a person added stays.
pub(crate) fn merge_config(
    mut existing: Map<String, Value>,
    app_id: u64,
    key_path: &Path,
    state_dir: &Path,
) -> Map<String, Value> {
    existing.insert("app_id".into(), json!(app_id));
    existing.insert("key_path".into(), json!(key_path));
    existing.insert("state_dir".into(), json!(state_dir));
    existing
}

/// Deletes the `*.tmp` files in `dir`: what a replace that was killed between writing and renaming left.
fn clear_temp_files(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let temp = entry
            .file_name()
            .to_str()
            .is_some_and(|n| n.ends_with(".tmp"));
        if temp
            && entry
                .file_type()
                .is_ok_and(|t| t.is_file() || t.is_symlink())
        {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// Creates `dir` 0700, or makes an existing one 0700.
fn private_dir(dir: &Path) -> Result<(), String> {
    create_dir(dir)
        .and_then(|()| fs::set_permissions(dir, fs::Permissions::from_mode(0o700)))
        .map_err(|e| format!("Can't create the App folder {}: {e}", dir.display()))
}

/// Replaces the file at `path` with `text`, 0600. The error names the path only.
fn write(path: &Path, text: &str) -> Result<(), String> {
    replace(path, text.as_bytes()).map_err(|e| format!("Can't write {}: {e}", path.display()))
}

/// Copies `exe` to `bin` (temp file + rename, 0700) unless its bytes are already there, keeping the file it replaces
/// as `<spec.prev_bin>` ([`prev_path`]). Returns whether it copied.
pub(crate) fn copy_binary(spec: &AppSpec, exe: &Path, bin: &Path) -> Result<bool, String> {
    let new = fs::read(exe)
        .map_err(|e| format!("Can't read this program's file {}: {e}", exe.display()))?;
    replace_binary(spec, &new, bin, true)
}

/// Puts `<spec.prev_bin>` back as `bin` (temp file + rename), keeping it.
fn restore_previous(spec: &AppSpec, bin: &Path) -> Result<(), String> {
    let prev = prev_path(spec, bin);
    own(&prev)?;
    let old = fs::read(&prev).map_err(|e| format!("Can't read {}: {e}", prev.display()))?;
    replace_binary(spec, &old, bin, false).map(drop)
}

/// The previous build beside `bin`.
pub(crate) fn prev_path(spec: &AppSpec, bin: &Path) -> PathBuf {
    bin.with_file_name(spec.prev_bin)
}

/// Writes `new` to `bin` (temp file + rename, 0700) unless it already holds it; with `keep`, the file it replaces
/// is kept as [`prev_path`] first. Returns whether it wrote.
fn replace_binary(spec: &AppSpec, new: &[u8], bin: &Path, keep: bool) -> Result<bool, String> {
    let fail = |e: io::Error| format!("Can't install the program at {}: {e}", bin.display());
    own(bin)?;
    let existed = match fs::read(bin) {
        Ok(old) if old == new => return Ok(false),
        Ok(_) => true,
        Err(e) if e.kind() == io::ErrorKind::NotFound => false,
        Err(e) => return Err(fail(e)),
    };
    let dir = bin.parent().expect("BIN has a folder");
    create_dir(dir).map_err(fail)?;
    if keep && existed {
        let prev = prev_path(spec, bin);
        own(&prev)?;
        // A hard link keeps the old file as it is when the rename below replaces `bin`.
        let _ = fs::remove_file(&prev);
        fs::hard_link(bin, &prev)
            .or_else(|_| fs::copy(bin, &prev).map(drop))
            .map_err(|e| format!("Can't keep the previous build as {}: {e}", prev.display()))?;
    }
    let tmp = temp_path(bin);
    let result = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o700)
        .open(&tmp)
        .and_then(|mut file| {
            file.write_all(new)?;
            file.sync_all()?;
            fs::rename(&tmp, bin)
        });
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result.map(|()| true).map_err(fail)
}

/// A temp file beside `path`, unique to this process.
fn temp_path(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".{}.tmp", std::process::id()));
    path.with_file_name(name)
}

/// How long another client's staging folder stays untouched before [`clear_staging`] reclaims it: past GitHub's
/// 1-hour manifest flow so a concurrent setup sitting on GitHub's Create page never loses its staged upload.
const STAGING_TTL: Duration = Duration::from_secs(2 * 60 * 60);

/// Deletes this process's own staging folder (when running from one) and any other staging folder in `staging` that
/// has been idle for [`STAGING_TTL`]: only folders named by a build id (64 lowercase hex digits). Best effort: a
/// folder left behind is only disk space.
pub(crate) fn clear_staging(staging: &Path, program: &str) {
    let own = own_staging_dir(staging);
    clear_staging_with(staging, program, own.as_deref(), STAGING_TTL);
}

/// [`clear_staging`] with explicit `own` folder and staleness threshold (for unit tests).
pub(crate) fn clear_staging_with(staging: &Path, program: &str, own: Option<&Path>, stale_after: Duration) {
    let Ok(entries) = fs::read_dir(staging) else {
        return;
    };
    let own_canon = own.and_then(|p| fs::canonicalize(p).ok());
    let now = SystemTime::now();
    for entry in entries.flatten() {
        let is_id = entry.file_name().to_str().is_some_and(is_build_id);
        if !is_id || !entry.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let path = entry.path();
        let is_own = own_canon
            .as_ref()
            .is_some_and(|o| fs::canonicalize(&path).ok().as_ref() == Some(o));
        if is_own {
            // Remove only our binary and the folder if empty: never clobber another client's in-flight `.upload.*`.
            let _ = fs::remove_file(path.join(program));
            let _ = fs::remove_dir(&path);
        } else if is_stale_dir(&path, now, stale_after) {
            let _ = fs::remove_dir_all(&path);
        }
    }
}

fn is_build_id(name: &str) -> bool {
    name.len() == 64 && name.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// The staging folder (`<staging>/<64-hex-id>`) that holds this running executable, if any.
fn own_staging_dir(staging: &Path) -> Option<PathBuf> {
    let exe = current_exe().ok()?;
    let dir = exe.parent()?;
    let parent = dir.parent()?;
    let staging = fs::canonicalize(staging).ok()?;
    let parent = fs::canonicalize(parent).ok()?;
    (parent == staging && is_build_id(dir.file_name()?.to_str()?)).then(|| dir.to_path_buf())
}

/// Whether `dir` and every entry directly inside it were last modified at least `stale_after` before `now`.
/// An unreadable mtime or a clock skew (`modified > now`) counts as fresh, the safe side.
fn is_stale_dir(dir: &Path, now: SystemTime, stale_after: Duration) -> bool {
    let old = |meta: fs::Metadata| {
        meta.modified()
            .ok()
            .and_then(|t| now.duration_since(t).ok())
            .is_some_and(|age| age >= stale_after)
    };
    let Ok(meta) = fs::symlink_metadata(dir) else {
        return false;
    };
    if !old(meta) {
        return false;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    for entry in entries {
        let Ok(entry) = entry else {
            return false;
        };
        let Ok(meta) = entry.metadata() else {
            return false;
        };
        if !old(meta) {
            return false;
        }
    }
    true
}
