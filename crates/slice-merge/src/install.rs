//! AM-32: `slice-merge install`, which Slice runs over SSH after uploading this binary to a staging folder. It reads a
//! [`Grant`] as JSON on stdin, exchanges its one-time code with GitHub for the new App and its key
//! ([`crate::setup::exchange`], as `slice-merge setup` does), so the key never passes through the laptop, and
//! installs or upgrades that App on this server ([`install`], which `setup` uses too):
//!
//! 0. deletes temp files a killed install left in the App's folder (one could hold the key);
//! 1. writes `<app_dir>/app.pem` (and `webhook-secret` when given) 0600, in a folder created 0700
//!    ([`crate::config::app_dir`]), replacing them whole;
//! 2. writes `<app_dir>/config.json` with `app_id`, `key_path` and an absolute `state_dir`
//!    (`$XDG_STATE_HOME/slice-merge/apps/<app>`, else `~/.local/state/slice-merge/apps/<app>`), keeping any other
//!    field a person added by hand (`interval_secs`, `jev_key_path`, `webhook`);
//! 3. copies this executable to `$HOME/` + [`slice_core::merge_app::BIN`] (temp file + rename, 0700) when its bytes
//!    differ, then deletes the staging folders under [`slice_core::merge_app::STAGING`];
//! 4. writes and (re)starts the App's service ([`crate::service`]), restarting every other App's service on this
//!    server too when the binary changed, and asks for linger on Linux;
//! 5. returns [`crate::status::read`] for the App.
//!
//! Running it again for the same App upgrades in place. Nothing it prints or returns holds the code or the key. When
//! `run` fails it still deletes the staging folders.

use crate::service::{self, Tools};
use crate::state::{create_dir, replace};
use serde_json::{Map, Value, json};
use slice_core::merge_app::{BIN, Bundle, Grant, STAGING, Status};
use std::fs;
use std::io::{self, Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

#[cfg(test)]
mod tests;

/// The most stdin `run` reads: a grant is well under a kilobyte.
const MAX_GRANT: usize = 1 << 20;

/// What a refused setup code tells Slice's user to do.
const AGAIN: &str = "Start Set up merge App again.";

/// Reads a [`Grant`] from `stdin`, exchanges its code for the App and installs it. The error is one sentence for
/// Slice to show. Whatever happens, the staging folders are gone afterwards.
pub fn run(stdin: impl Read) -> Result<Status, String> {
    let result = read_grant(stdin).and_then(|grant| {
        // A refusal that doesn't depend on the App's name comes first, while the code is still unused.
        preflight()?;
        let created = crate::setup::exchange(grant.code.expose(), AGAIN)?;
        install(&created.bundle(), &Tools::system())
    });
    if result.is_err()
        && let Ok(home) = service::home()
    {
        clear_staging(&home.join(STAGING));
    }
    result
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

/// The checks [`install`] makes that don't need the App's name: the home, the binary's path and the config root.
fn preflight() -> Result<(), String> {
    let bin = service::home()?.join(BIN);
    service::holdable(&bin)?;
    let root = crate::config::root();
    for path in [&root, &root.join("apps"), &bin] {
        own(path)?;
    }
    Ok(())
}

/// Installs `bundle`, using `tools` for the service manager (tests pass fakes).
pub fn install(bundle: &Bundle, tools: &Tools) -> Result<Status, String> {
    let app = &bundle.app;
    if !bundle.key.expose().trim_start().starts_with("-----BEGIN ") {
        return Err("The App's key isn't a PEM private key.".into());
    }
    let home = service::home()?;
    let dir = crate::config::app_dir(app);
    let state_dir = crate::config::app_state_dir(app);
    let bin = home.join(BIN);
    for path in [&dir, &state_dir, &bin] {
        service::holdable(path)?;
    }
    let key_path = dir.join("app.pem");
    let config_path = dir.join("config.json");
    let secret_path = dir.join("webhook-secret");
    // Every check before the first write, so a refusal leaves the server as it was.
    for path in [&dir, &key_path, &config_path, &secret_path, &bin] {
        own(path)?;
    }
    let config = merge_config(
        read_config(&config_path)?,
        bundle.app_id,
        &key_path,
        &state_dir,
    );
    let text = serde_json::to_string_pretty(&config).map_err(|e| e.to_string())?;
    let parsed = crate::config::parse(&text)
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
    write(&config_path, &text)?;
    create_dir(&state_dir)
        .map_err(|e| format!("Can't create the state folder {}: {e}", state_dir.display()))?;

    let exe =
        std::env::current_exe().map_err(|e| format!("Can't find this program's file: {e}"))?;
    let changed = copy_binary(&exe, &bin)?;
    clear_staging(&home.join(STAGING));

    service::start(app, tools)?;
    if changed {
        for other in crate::config::apps().iter().filter(|other| *other != app) {
            // This App is installed; another App that won't restart keeps its old build until it does.
            if let Err(e) = service::restart(other, tools) {
                eprintln!("slice-merge: {e}");
            }
        }
    }
    service::enable_linger(tools);
    Ok(crate::status::read_with(&parsed, crate::now(), tools))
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

/// Ok when `path` is missing, or this user's and not a symbolic link.
pub(crate) fn own(path: &Path) -> Result<(), String> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("Can't check {}: {e}", path.display())),
    };
    if meta.file_type().is_symlink() {
        return Err(format!(
            "{} is a symbolic link, which install won't write through; remove it and install again.",
            path.display()
        ));
    }
    if meta.uid() != service::uid() {
        return Err(format!(
            "{} belongs to another user; remove it or install as its owner.",
            path.display()
        ));
    }
    Ok(())
}

/// Deletes the `*.tmp` files in `dir`: what a replace that was killed between writing and renaming left (it may hold
/// the key). Best effort.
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

/// Copies `exe` to `bin` (temp file + rename, 0700) unless its bytes are already there. Returns whether it copied.
pub(crate) fn copy_binary(exe: &Path, bin: &Path) -> Result<bool, String> {
    let fail = |e: io::Error| format!("Can't install the program at {}: {e}", bin.display());
    let new = fs::read(exe)
        .map_err(|e| format!("Can't read this program's file {}: {e}", exe.display()))?;
    own(bin)?;
    match fs::read(bin) {
        Ok(old) if old == new => return Ok(false),
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(fail(e)),
    }
    let dir = bin.parent().expect("BIN has a folder");
    create_dir(dir).map_err(fail)?;
    let tmp = temp_path(bin);
    let result = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o700)
        .open(&tmp)
        .and_then(|mut file| {
            file.write_all(&new)?;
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

/// Deletes the upload folders in `staging`: only folders named by a build id (64 lowercase hex digits). Best
/// effort: a folder left behind is only disk space.
pub(crate) fn clear_staging(staging: &Path) {
    let Ok(entries) = fs::read_dir(staging) else {
        return;
    };
    for entry in entries.flatten() {
        let is_id = entry.file_name().to_str().is_some_and(|name| {
            name.len() == 64 && name.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        });
        if is_id && entry.file_type().is_ok_and(|t| t.is_dir()) {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}
