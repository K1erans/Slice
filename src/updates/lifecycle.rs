//! The GUI keeps its end of a private pipe open. Only a staged, acknowledged
//! download may install, and only after every copy of Slice has exited.
use super::{Build, feed, install};
use std::{
    fs::{self, File},
    io::{BufRead, BufReader, Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    process::{ChildStdin, Command, Stdio},
    sync::OnceLock,
};

pub(super) const HELPER: &str = "--slice-update-helper";
const FAILED: &str = "The updater stopped. Check the installation and try again.";
const STORAGE: &str = "Slice needs write access to your Applications folder.";
static RUNNING: OnceLock<File> = OnceLock::new();

/// The Slice.app `executable` runs from, if it is in one of the `applications` folders
/// and belongs to `owner`. The update locks are per account, so when accounts share a copy in
/// /Applications only the one that installed it may replace it.
fn installed_app(applications: &[PathBuf], executable: &Path, owner: u32) -> Option<PathBuf> {
    let installed = applications
        .iter()
        .map(|dir| dir.join(super::APP_NAME))
        .find(|app| app.join("Contents/MacOS/slice") == executable)?;
    let owned = fs::symlink_metadata(&installed).ok()?.uid() == owner;
    (owned && executable.canonicalize().ok()? == executable).then_some(installed)
}

pub(super) fn paths() -> Option<(PathBuf, PathBuf)> {
    let home = std::env::home_dir()?.canonicalize().ok()?;
    let installed = installed_app(
        &["/Applications".into(), home.join("Applications")],
        &std::env::current_exe().ok()?,
        fs::metadata(&home).ok()?.uid(),
    )?;
    let dir = home
        .join("Library/Application Support")
        .join(super::BUNDLE_ID)
        .join("Updates");
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)
        .ok()?;
    (dir.canonicalize().ok()? == dir).then_some((installed, dir))
}

fn lockfile(dir: &Path, name: &str) -> std::io::Result<File> {
    fs::OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .mode(0o600)
        .open(dir.join(name))
}

pub(super) fn lock(dir: &Path, name: &str, shared: bool) -> Result<File, String> {
    let file = lockfile(dir, name).map_err(|_| STORAGE)?;
    let result = if shared {
        file.try_lock_shared()
    } else {
        file.try_lock()
    };
    result.map_err(|_| "Another copy of Slice is updating.".to_owned())?;
    Ok(file)
}

pub(super) fn register(dir: PathBuf) -> Option<PathBuf> {
    let file = lockfile(&dir, "running").ok()?;
    file.lock_shared().ok()?;
    RUNNING.set(file).ok()?;
    Some(dir)
}

pub(super) struct Pending {
    pub number: u64,
    pipe: ChildStdin,
    waiter: std::thread::JoinHandle<()>,
}

impl Pending {
    fn send(&mut self, command: u8) -> Result<(), String> {
        self.pipe.write_all(&[command]).map_err(|_| FAILED.into())
    }

    pub fn arm(&mut self) -> Result<(), String> {
        self.send(b'y')
    }

    pub fn stopped(&self) -> bool {
        self.waiter.is_finished()
    }

    pub fn cancel(&mut self) {
        let _ = self.send(b'n');
    }
}

pub(super) fn check(manual: bool) -> Result<Option<Pending>, String> {
    let exe = std::env::current_exe().map_err(|_| FAILED)?;
    check_with(&exe, manual)
}

fn check_with(exe: &Path, manual: bool) -> Result<Option<Pending>, String> {
    let mut child = Command::new(exe)
        .arg(HELPER)
        .args(manual.then_some("--manual"))
        .current_dir("/")
        .env_clear()
        .env("HOME", std::env::home_dir().ok_or(FAILED)?)
        .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| FAILED)?;
    let mut line = String::new();
    let mut input = BufReader::new(child.stdout.take().ok_or(FAILED)?);
    let result: Result<Option<u64>, String> = input
        .read_line(&mut line)
        .ok()
        .and_then(|_| serde_json::from_str(&line).ok())
        .unwrap_or_else(|| Err(FAILED.into()));
    match result {
        Ok(Some(number)) => {
            let pipe = child.stdin.take().ok_or(FAILED)?;
            let waiter = std::thread::spawn(move || {
                let _ = child.wait();
            });
            Ok(Some(Pending {
                number,
                pipe,
                waiter,
            }))
        }
        other => {
            child.stdin.take();
            let _ = child.wait();
            other.map(|_| None)
        }
    }
}

pub(super) fn armed(mut pipe: impl Read) -> bool {
    let mut byte = [0];
    pipe.read_exact(&mut byte).is_ok() && byte == *b"y" && matches!(pipe.read(&mut byte), Ok(0))
}

pub(super) fn workspace(parent: &Path) -> Result<tempfile::TempDir, String> {
    tempfile::Builder::new()
        .prefix(".slice-update-")
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in(parent)
        .map_err(|_| STORAGE.into())
}

pub(super) fn helper(current: &Build, installed: &Path, dir: &Path) {
    let manual = std::env::args_os()
        .nth(2)
        .is_some_and(|value| value == "--manual");
    let prepare = || {
        if !manual && !super::enabled(dir) {
            return Err("Automatic updates are paused.".into());
        }
        let guard = lock(dir, "checking", false)?;
        let workspace = workspace(installed.parent().ok_or(STORAGE)?)?;
        let archive = workspace.path().join("Slice.zip");
        let Some(next) = feed::download(current, &archive)? else {
            return Ok(None);
        };
        let stage = workspace.path().join("stage");
        fs::create_dir(&stage).map_err(|_| STORAGE)?;
        let app = install::stage(&archive, &stage, &next, Some(install::DEVELOPER_ID))?;
        Ok::<_, String>(Some((guard, workspace, app, next)))
    };
    let result = prepare();
    let summary = result
        .as_ref()
        .map(|it| it.as_ref().map(|(_, _, _, next)| next.number));
    if writeln!(
        std::io::stdout(),
        "{}",
        serde_json::to_string(&summary).unwrap()
    )
    .is_err()
    {
        return;
    }
    let Ok(Some((_guard, _workspace, app, next))) = result else {
        return;
    };
    if !armed(std::io::stdin()) {
        return;
    }
    let apply = || {
        let running = lockfile(dir, "running").map_err(|_| STORAGE)?;
        running.lock().map_err(|_| STORAGE)?;
        if !manual && !super::enabled(dir) {
            return Ok(());
        }
        install::apply(installed, &app, current, &next)
    };
    if let Err(message) = apply()
        && let Ok(mut error) = tempfile::NamedTempFile::new_in(dir)
        && error.write_all(message.as_bytes()).is_ok()
    {
        let _ = error.persist(dir.join("error"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_exact_canonical_install_locations_enable_updates() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().canonicalize().unwrap();
        let owner = fs::metadata(&home).unwrap().uid();
        let folders = [home.join("System"), home.join("Applications")];
        for (path, accepted) in [
            ("System/Slice.app", true),
            ("Applications/Slice.app", true),
            ("Applications/Other.app", false),
            ("Applications/Slice 2.app", false),
            ("Downloads/Slice.app", false),
            ("Applications/nested/Slice.app", false),
        ] {
            let app = home.join(path);
            let exe = app.join("Contents/MacOS/slice");
            fs::create_dir_all(exe.parent().unwrap()).unwrap();
            fs::write(&exe, []).unwrap();
            assert_eq!(installed_app(&folders, &exe, owner), accepted.then_some(app));
            assert!(installed_app(&folders, &exe, owner + 1).is_none(), "another account's copy");
            fs::remove_file(&exe).unwrap();
            std::os::unix::fs::symlink("/bin/sh", &exe).unwrap();
            assert!(installed_app(&folders, &exe, owner).is_none());
        }
    }

    #[test]
    fn helper_that_exits_after_acknowledgement_is_detected() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("helper");
        fs::write(
            &exe,
            r#"#!/bin/sh
echo '{"Ok":12}'
/bin/dd bs=1 count=1 of=/dev/null
exit 1
"#,
        )
        .unwrap();
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o700)).unwrap();
        let mut pending = check_with(&exe, false).unwrap().unwrap();
        assert_eq!(pending.number, 12);
        pending.arm().unwrap();
        for _ in 0..100 {
            if pending.stopped() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("failed helper remained active");
    }
}
