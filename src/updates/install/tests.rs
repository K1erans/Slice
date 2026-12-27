use super::*;
use std::os::unix::fs::symlink;
use tempfile::tempdir;

fn archive_with(base: &Path, include_assets: bool) -> PathBuf {
    let files = REQUIRED_FILES
        .into_iter()
        .chain(OPTIONAL_FILES.into_iter().filter(|_| include_assets));
    for (name, limit) in files {
        let path = base.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, name.as_bytes()).unwrap();
        assert!(name.len() < limit as usize);
    }
    zip(base, "Slice.zip", "Slice.app");
    base.join("Slice.zip")
}

fn archive(base: &Path) -> PathBuf {
    archive_with(base, true)
}

fn zip(base: &Path, zip: &str, path: &str) {
    assert!(
        Command::new("/usr/bin/zip")
            .current_dir(base)
            .args(["-qrXy", zip, path])
            .status()
            .unwrap()
            .success()
    );
}

#[test]
fn only_known_bundle_members_are_written_and_modes_are_restored() {
    let base = tempdir().unwrap();
    let out = tempdir().unwrap();
    extract(&archive(base.path()), out.path()).unwrap();
    let app = out.path().join("Slice.app");
    let before = fingerprint(&app).unwrap();
    let alias = out.path().join("alias.app");
    symlink(&app, &alias).unwrap();
    assert!(
        fingerprint(&alias).is_err(),
        "do not replace a symlink to another app"
    );
    let extras = app.join("Contents/hidden");
    fs::write(&extras, "personal data").unwrap();
    assert!(
        fingerprint(&app).is_err(),
        "do not rotate a backup with unrelated files"
    );
    fs::remove_file(&extras).unwrap();
    let exe = app.join("Contents/MacOS/slice");
    assert_eq!(fs::read(&exe).unwrap(), b"Slice.app/Contents/MacOS/slice");
    assert_eq!(
        fs::metadata(&exe).unwrap().permissions().mode() & 0o777,
        0o755
    );
    fs::write(&exe, b"changed after validation").unwrap();
    assert_ne!(fingerprint(&app).unwrap(), before);
    fs::remove_file(&exe).unwrap();
    symlink("/bin/sh", &exe).unwrap();
    assert!(fingerprint(&app).is_err());
}

#[test]
fn reject_corruption_and_unexpected_members_before_installing() {
    let base = tempdir().unwrap();
    let out = tempdir().unwrap();
    let archive_path = archive(base.path());
    let build = Build {
        number: 3,
        sha: "a".repeat(40),
    };
    assert!(
        stage(&archive_path, out.path(), &build, None).is_err(),
        "not a signed arm64 app"
    );
    let fresh = tempdir().unwrap();
    fs::write(base.path().join("unexpected"), b"file").unwrap();
    zip(base.path(), "Slice.zip", "unexpected");
    assert!(extract(&archive_path, fresh.path()).is_err());
    fs::write(&archive_path, b"not an archive").unwrap();
    assert!(extract(&archive_path, fresh.path()).is_err());
    assert!(!fresh.path().join("Slice.app").exists());
}

#[test]
fn do_not_extract_archive_supplied_paths_or_overwrite_existing_content() {
    let base = tempdir().unwrap();
    let archive_path = archive(base.path());
    let out = tempdir().unwrap();
    symlink(base.path().join("Slice.app"), out.path().join("Slice.app")).unwrap();
    assert!(extract(&archive_path, out.path()).is_err());
    let fresh = tempdir().unwrap();
    symlink("../../unrelated", base.path().join("Slice.app/link")).unwrap();
    zip(base.path(), "Slice.zip", "Slice.app");
    assert!(extract(&archive_path, fresh.path()).is_err());
    assert!(!fresh.path().join("Slice.app/link").is_symlink());
}

#[test]
fn reject_a_renamed_bundle_even_with_valid_contents() {
    let base = tempdir().unwrap();
    let out = tempdir().unwrap();
    archive(base.path());
    fs::rename(base.path().join("Slice.app"), base.path().join("Other.app")).unwrap();
    zip(base.path(), "mixed.zip", "Other.app");
    assert!(extract(&base.path().join("mixed.zip"), out.path()).is_err());
}

#[test]
fn duplicates_and_traversal_are_invalid() {
    for names in [
        "Slice.zip\nSlice.zip\n",
        "../Slice.zip\n",
        "/Slice.zip",
        "",
        "Slice.zip\nother\n",
    ] {
        assert!(members(names, &["Slice.zip"], &[], &[]).is_err(), "{names:?}");
    }
}

#[test]
fn assets_catalog_is_extracted_fingerprinted_and_legacy_four_file_bundles_still_work() {
    let full_base = tempdir().unwrap();
    let full_out = tempdir().unwrap();
    extract(&archive_with(full_base.path(), true), full_out.path()).unwrap();
    let full_app = full_out.path().join("Slice.app");
    let assets = full_app.join("Contents/Resources/Assets.car");
    assert_eq!(
        fs::read(&assets).unwrap(),
        b"Slice.app/Contents/Resources/Assets.car"
    );
    let full_hash = fingerprint(&full_app).unwrap();

    let legacy_base = tempdir().unwrap();
    let legacy_out = tempdir().unwrap();
    extract(&archive_with(legacy_base.path(), false), legacy_out.path()).unwrap();
    let legacy_app = legacy_out.path().join("Slice.app");
    assert!(!legacy_app.join("Contents/Resources/Assets.car").exists());
    let legacy_hash = fingerprint(&legacy_app).unwrap();
    assert_ne!(full_hash, legacy_hash);

    // Symlinked or extra files in Resources are still rejected.
    fs::remove_file(&assets).unwrap();
    symlink("/etc/passwd", &assets).unwrap();
    assert!(fingerprint(&full_app).is_err());
    fs::remove_file(&assets).unwrap();
    fs::write(full_app.join("Contents/Resources/extra.png"), b"nope").unwrap();
    assert!(fingerprint(&full_app).is_err());
}

#[test]
fn only_slice_has_a_backup_slot() {
    let applications = Path::new("/home/test/Applications");
    assert_eq!(
        backup_path(&applications.join("Slice.app")),
        Some(applications.join(".Slice-previous.app"))
    );
    assert_eq!(backup_path(&applications.join("Copy.app")), None);
}

#[test]
fn never_install_older_or_same_build() {
    let dir = tempdir().unwrap();
    let app = dir.path().join("Slice.app");
    fs::create_dir(&app).unwrap();
    let staged = Staged {
        path: dir.path().join("update/Slice.app"),
        hash: blake3::hash(b""),
    };
    let current = Build {
        number: 3,
        sha: "a".repeat(40),
    };
    for number in [0, 2, 3] {
        let next = Build {
            number,
            sha: "c".repeat(40),
        };
        assert!(apply(&app, &staged, &current, &next).is_err());
        assert!(app.exists());
        assert!(!dir.path().join(".Slice-previous.app").exists());
    }
}

#[cfg(target_os = "macos")]
#[test]
fn failed_post_swap_check_restores_both_app_and_previous_backup() {
    let dir = tempdir().unwrap();
    let installed = dir.path().join("Slice.app");
    let backup = dir.path().join(".Slice-previous.app");
    let pending = dir.path().join("staged/Slice.app");
    for (bundle, marker) in [
        (&installed, "installed"),
        (&backup, "previous"),
        (&pending, "invalid"),
    ] {
        fs::create_dir_all(bundle).unwrap();
        fs::write(bundle.join("marker"), marker).unwrap();
    }
    let staged = Staged {
        path: pending,
        hash: blake3::hash(b"unavailable"),
    };
    let next = Build {
        number: 2,
        sha: "b".repeat(40),
    };
    // A broken candidate must be swapped back even if the first swap succeeded.
    let error = replace(&installed, &backup, true, &staged, &next).unwrap_err();
    assert!(error.contains("Restored"), "{error}");
    assert_eq!(
        fs::read_to_string(installed.join("marker")).unwrap(),
        "installed"
    );
    assert_eq!(
        fs::read_to_string(backup.join("marker")).unwrap(),
        "previous"
    );
    assert_eq!(
        fs::read_to_string(staged.path.join("marker")).unwrap(),
        "invalid"
    );
}
