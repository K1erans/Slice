//! Install only the bundle files our macOS workflow produces, signed with
//! Slice's Developer ID. The hash binds the checked bytes across the wait for
//! Slice to quit.

use super::Build;
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

const MIB: u64 = 1024 * 1024;
const REQUIRED_FILES: [(&str, u64); 4] = [
    ("Slice.app/Contents/Info.plist", MIB),
    ("Slice.app/Contents/MacOS/slice", 512 * MIB),
    ("Slice.app/Contents/Resources/Slice.icns", 16 * MIB),
    ("Slice.app/Contents/_CodeSignature/CodeResources", MIB),
];
/// Compiled asset catalog holding the light and dark app icon variants. Optional so
/// existing 4-file installations and backups can still be validated and rotated.
const OPTIONAL_FILES: [(&str, u64); 1] = [
    ("Slice.app/Contents/Resources/Assets.car", 16 * MIB),
];
const DIRS: [&str; 5] = [
    "Slice.app/",
    "Slice.app/Contents/",
    "Slice.app/Contents/MacOS/",
    "Slice.app/Contents/Resources/",
    "Slice.app/Contents/_CodeSignature/",
];
const INVALID: &str = "The Slice update is incomplete or damaged.";
const STAGING: &str = "Could not prepare the update. Check available space and permissions.";
const BLOCKED: &str = "Could not replace Slice. Check the app and its backup in the Applications folder.";
/// What a release must be signed with: a Developer ID Application certificate from Apple for
/// Slice's team. An ad-hoc signature or another developer's never passes.
pub(super) const DEVELOPER_ID: &str = "anchor apple generic \
    and identifier \"io.github.K1erans.Slice\" \
    and certificate 1[field.1.2.840.113635.100.6.2.6] exists \
    and certificate leaf[field.1.2.840.113635.100.6.1.13] exists \
    and certificate leaf[subject.OU] = \"LM9GGH782W\"";

#[derive(Debug)]
pub(super) struct Staged {
    path: PathBuf,
    hash: blake3::Hash,
}

/// Unpacks `archive` and checks it is `build` and, when given, meets the code signing
/// `requirement`. Only tests of an unsigned package pass none.
pub(super) fn stage(
    archive: &Path,
    stage_dir: &Path,
    build: &Build,
    requirement: Option<&str>,
) -> Result<Staged, String> {
    extract(archive, stage_dir)?;
    let path = stage_dir.join("Slice.app");
    let hash = fingerprint(&path)?;
    validate(&path, Some(build))?;
    if let Some(requirement) = requirement {
        signature(&path, Some(requirement))?;
    }
    Ok(Staged { path, hash })
}

// No archive path or permission is ever passed to the filesystem. Even a
// symlink entry can only be streamed into a new regular file at a fixed path.
fn extract(archive: &Path, stage_dir: &Path) -> Result<(), String> {
    let names = listing(archive)?;
    let required = REQUIRED_FILES.map(|(path, _)| path);
    let optional = OPTIONAL_FILES.map(|(path, _)| path);
    members(&names, &required, &optional, &DIRS)?;
    for dir in DIRS {
        fs::create_dir(stage_dir.join(dir)).map_err(|_| STAGING)?;
    }
    let present: std::collections::HashSet<&str> = names.lines().collect();
    for (path, cap) in REQUIRED_FILES
        .into_iter()
        .chain(OPTIONAL_FILES.into_iter().filter(|(p, _)| present.contains(p)))
    {
        let mut file = File::create_new(stage_dir.join(path)).map_err(|_| STAGING)?;
        unzip(archive, Some(path), &mut file, cap)?;
        if path.ends_with("/slice") {
            file.set_permissions(fs::Permissions::from_mode(0o755))
                .map_err(|_| STAGING)?;
        }
    }
    Ok(())
}

fn listing(zip: &Path) -> Result<String, String> {
    let mut names = Vec::new();
    unzip(zip, None, &mut names, 4096)?;
    String::from_utf8(names).map_err(|_| INVALID.into())
}

fn members(listing: &str, required: &[&str], optional: &[&str], dirs: &[&str]) -> Result<(), String> {
    let mut seen = std::collections::HashSet::new();
    for name in listing.lines() {
        if (!required.contains(&name) && !optional.contains(&name) && !dirs.contains(&name))
            || !seen.insert(name)
        {
            return Err(INVALID.into());
        }
    }
    if !required.iter().all(|name| seen.contains(name)) {
        return Err(INVALID.into());
    }
    Ok(())
}

fn unzip(zip: &Path, entry: Option<&str>, out: &mut impl Write, cap: u64) -> Result<(), String> {
    let mut command = Command::new("/usr/bin/unzip");
    // Keep home-directory characters out of Info-ZIP's wildcard expansion.
    command
        .env_clear()
        .current_dir(zip.parent().ok_or(INVALID)?);
    let archive = zip.file_name().ok_or(INVALID)?;
    if let Some(member) = entry {
        command.arg("-p").arg(archive).arg(member);
    } else {
        command.args(["-Z", "-1"]).arg(archive);
    }
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| INVALID)?;
    let copied = io::copy(&mut child.stdout.take().unwrap().take(cap + 1), out);
    if !matches!(copied, Ok(n) if n > 0 && n <= cap) {
        let _ = child.kill();
        let _ = child.wait();
        return Err(INVALID.into());
    }
    if !child.wait().is_ok_and(|status| status.success()) {
        return Err(INVALID.into());
    }
    Ok(())
}

fn fingerprint(app: &Path) -> Result<blake3::Hash, String> {
    let mut hash = blake3::Hasher::new();
    let mut present_optional = Vec::new();
    for (name, limit) in OPTIONAL_FILES {
        let path = app.join(name.strip_prefix("Slice.app/").unwrap());
        match fs::symlink_metadata(&path) {
            Ok(_) => present_optional.push((name, limit)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(_) => return Err(INVALID.into()),
        }
    }
    // A backup gets rotated only if its tree contains exactly the expected bundle.
    // Refuse unexpected contents and links, including in the parent directories.
    for dir in DIRS {
        // Joining an empty path adds a slash, which makes lstat follow a link.
        let path = match dir
            .strip_prefix("Slice.app/")
            .unwrap()
            .trim_end_matches('/')
        {
            "" => app.to_path_buf(),
            relative => app.join(relative),
        };
        if !fs::symlink_metadata(&path).is_ok_and(|m| m.is_dir()) {
            return Err(INVALID.into());
        }
        let expected = DIRS
            .iter()
            .copied()
            .chain(REQUIRED_FILES.map(|(p, _)| p))
            .chain(present_optional.iter().map(|(p, _)| *p))
            .filter(|name| Path::new(name).parent() == Some(Path::new(dir)))
            .count();
        if fs::read_dir(path).map_err(|_| INVALID)?.count() != expected {
            return Err(INVALID.into());
        }
    }
    let hash_file = |hash: &mut blake3::Hasher, name: &str, limit: u64| -> Result<(), String> {
        let path = app.join(name.strip_prefix("Slice.app/").unwrap());
        let metadata = fs::symlink_metadata(&path).map_err(|_| INVALID)?;
        if !metadata.is_file()
            || metadata.len() == 0
            || metadata.len() > limit
            || metadata.permissions().mode() & 0o6000 != 0
            || (name.ends_with("/slice") && metadata.permissions().mode() & 0o111 == 0)
        {
            return Err(INVALID.into());
        }
        hash.update(&metadata.len().to_le_bytes());
        hash.update_reader(File::open(path).map_err(|_| INVALID)?)
            .map_err(|_| INVALID)?;
        Ok(())
    };
    for (name, limit) in REQUIRED_FILES {
        hash_file(&mut hash, name, limit)?;
    }
    for (name, limit) in OPTIONAL_FILES {
        if present_optional.iter().any(|(p, _)| *p == name) {
            hash.update(&[1]);
            hash_file(&mut hash, name, limit)?;
        } else {
            hash.update(&[0]);
        }
    }
    Ok(hash.finalize())
}

fn validate(app: &Path, expected: Option<&Build>) -> Result<(), String> {
    let mut header = [0u8; 16];
    File::open(app.join("Contents/MacOS/slice"))
        .and_then(|mut f| f.read_exact(&mut header))
        .map_err(|_| INVALID)?;
    // A thin little-endian 64-bit Apple Silicon executable, not a library.
    if header[..8] != [0xcf, 0xfa, 0xed, 0xfe, 12, 0, 0, 1] || header[12..] != [2, 0, 0, 0] {
        return Err(INVALID.into());
    }
    let field = |name: &str| -> Result<String, String> {
        let output = Command::new("/usr/bin/plutil")
            .env_clear()
            .args(["-extract", name, "raw", "-expect", "string", "-o", "-"])
            .arg(app.join("Contents/Info.plist"))
            .output()
            .map_err(|_| INVALID)?;
        if !output.status.success() {
            return Err(INVALID.into());
        }
        let mut value = String::from_utf8(output.stdout).map_err(|_| INVALID)?;
        if value.ends_with('\n') {
            value.pop();
        }
        Ok(value)
    };
    if field("CFBundleIdentifier")? != super::BUNDLE_ID || field("CFBundleExecutable")? != "slice" {
        return Err(INVALID.into());
    }
    if let Some(build) = expected
        && (field("CFBundleVersion")? != build.number.to_string()
            || field("SliceCommit")? != build.sha)
    {
        return Err(INVALID.into());
    }
    signature(app, None)
}

fn signature(app: &Path, requirement: Option<&str>) -> Result<(), String> {
    let mut command = Command::new("/usr/bin/codesign");
    command.env_clear().args(["--verify", "--deep", "--strict"]);
    if let Some(requirement) = requirement {
        command.arg(format!("-R={requirement}"));
    }
    let signature = command
        .arg(app)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    if !signature.is_ok_and(|s| s.success()) {
        return Err("Slice failed the macOS signature check.".into());
    }
    Ok(())
}

fn backup_path(installed: &Path) -> Option<PathBuf> {
    (installed.file_name()? == super::APP_NAME)
        .then(|| installed.with_file_name(super::BACKUP_NAME))
}

pub(super) fn apply(
    installed: &Path,
    staged: &Staged,
    current: &Build,
    next: &Build,
) -> Result<(), String> {
    let backup = backup_path(installed).ok_or(INVALID)?;
    if next.number <= current.number || fingerprint(&staged.path)? != staged.hash {
        return Err(INVALID.into());
    }
    validate(&staged.path, Some(next))?;
    let rotate = backup.try_exists().map_err(|_| BLOCKED)?;
    if rotate {
        fingerprint(&backup)?;
        validate(&backup, None)?;
    }
    fingerprint(installed)?;
    validate(installed, Some(current))?;
    replace(installed, &backup, rotate, staged, next)
}

fn replace(
    installed: &Path,
    backup: &Path,
    rotate: bool,
    staged: &Staged,
    next: &Build,
) -> Result<(), String> {
    // Put the candidate in the backup slot first, so even a crash in the
    // final swap cannot strand the user's last working app in a tempdir.
    move_bundle(&staged.path, backup, rotate)?;
    if let Err(e) = move_bundle(installed, backup, true) {
        let _ = move_bundle(backup, &staged.path, rotate);
        return Err(e);
    }
    if fingerprint(installed).is_ok_and(|h| h == staged.hash)
        && validate(installed, Some(next)).is_ok()
    {
        return Ok(());
    }
    move_bundle(installed, backup, true)
        .map_err(|_| format!("Restore {} to recover the prior version.", backup.display()))?;
    let _ = move_bundle(backup, &staged.path, rotate);
    Err("The update failed validation. Restored the previous version.".into())
}

#[cfg(target_os = "macos")]
fn move_bundle(from: &Path, to: &Path, exchange: bool) -> Result<(), String> {
    use std::{
        ffi::{CString, c_char, c_int, c_uint},
        os::unix::ffi::OsStrExt,
    };
    const RENAME_SWAP: c_uint = 2;
    const RENAME_EXCL: c_uint = 4;
    unsafe extern "C" {
        fn renamex_np(from: *const c_char, to: *const c_char, flags: c_uint) -> c_int;
    }
    let from = CString::new(from.as_os_str().as_bytes()).map_err(|_| BLOCKED)?;
    let to = CString::new(to.as_os_str().as_bytes()).map_err(|_| BLOCKED)?;
    let flags = if exchange { RENAME_SWAP } else { RENAME_EXCL };
    // SAFETY: the two C strings stay alive for this synchronous Darwin call.
    if unsafe { renamex_np(from.as_ptr(), to.as_ptr(), flags) } != 0 {
        return Err(BLOCKED.into());
    }
    Ok(())
}

#[cfg(not(target_os = "macos"))]
fn move_bundle(_: &Path, _: &Path, _: bool) -> Result<(), String> {
    Err(BLOCKED.into())
}

#[cfg(test)]
mod tests;
