use super::*;
use std::os::unix::fs::PermissionsExt;

const SPEC: AppSpec = AppSpec {
    program: "slice-merge",
    subcommand: "merge",
    label: "merge App",
    bin: slice_core::merge_app::BIN,
    legacy_bin: slice_core::merge_app::LEGACY_MERGE_BIN,
    staging: slice_core::merge_app::STAGING,
    prev_bin: slice_core::merge_app::PREV_BIN,
    dir_name: "slice-merge",
    config_env: "SLICE_MERGE_CONFIG",
    api_url_env: "SLICE_MERGE_API_URL",
    tools_env: "SLICE_MERGE_TOOLS",
    watch_env: "SLICE_MERGE_WATCH_SECS",
    unit_prefix: "slice-merge-",
    unit_description: "Slice merge App",
    launchd_prefix: "dev.slice.merge.",
    default_app: "slice-merge",
    setup_again: "Start Set up merge App again.",
};

const KEY: &str = "-----BEGIN RSA PRIVATE KEY-----\nSECRETBYTES\n-----END RSA PRIVATE KEY-----\n";

const CODE: &str = "SECRETCODE123";

#[test]
fn a_grant_parses_with_whitespace_around_it() {
    let text = format!("  \n{}\n", json!({"code": CODE, "owner": "o"}));
    let grant = read_grant(text.as_bytes()).unwrap();
    assert_eq!(grant.code.expose(), CODE);
    assert_eq!(grant.owner, "o");
}

#[test]
fn a_bad_grant_is_refused_without_quoting_it() {
    for text in [
        "null".to_string(),
        "[]".into(),
        json!({"code": 5, "owner": CODE}).to_string(),
        json!({"code": CODE, "owner": "o", CODE: 1}).to_string(),
        json!({"code": CODE}).to_string(),
        json!({"app": "octo", "app_id": 3, "owner": "o", "key": KEY}).to_string(),
        format!(
            "{} {}",
            json!({"code": CODE, "owner": "o"}),
            json!({"code": CODE, "owner": "o"})
        ),
    ] {
        let e = read_grant(text.as_bytes()).unwrap_err();
        assert!(!e.contains("SECRET") && !e.contains("BEGIN"), "{e}");
        assert!(e.contains("invalid"), "{e}");
    }
}

#[test]
fn a_grant_cut_off_says_it_didnt_arrive_whole() {
    let whole = json!({"code": CODE, "owner": "o"}).to_string();
    for cut in ["", "  ", &whole[..whole.len() - 1], &whole[..10]] {
        assert_eq!(
            read_grant(cut.as_bytes()).unwrap_err(),
            "The setup data from Slice didn't arrive whole.",
            "{cut:?}"
        );
    }
}

#[test]
fn too_much_stdin_is_refused_before_parsing() {
    let e = read_grant(std::io::repeat(b' ').take(MAX_GRANT as u64 + 10)).unwrap_err();
    assert!(e.contains("too big"), "{e}");
}

#[test]
fn the_config_keeps_added_fields_and_install_sets_its_own() {
    let existing =
        json!({"app_id": 1, "key_path": "/old", "interval_secs": 5, "webhook": {"listen": "x"}});
    let Value::Object(existing) = existing else {
        unreachable!()
    };
    let merged = merge_config(existing, 2, Path::new("/k.pem"), Path::new("/state"));
    assert_eq!(
        Value::Object(merged),
        json!({"app_id": 2, "key_path": "/k.pem", "state_dir": "/state", "interval_secs": 5, "webhook": {"listen": "x"}})
    );
}

#[test]
fn the_binary_is_copied_0700_only_when_its_bytes_differ() {
    let dir = tempfile::tempdir().unwrap();
    let exe = dir.path().join("exe");
    std::fs::write(&exe, "build 2").unwrap();
    let bin = dir.path().join("a/b/slice-merge");
    assert_eq!(copy_binary(&SPEC, &exe, &bin), Ok(true));
    assert_eq!(std::fs::read(&bin).unwrap(), b"build 2");
    assert_eq!(
        std::fs::metadata(&bin).unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert_eq!(copy_binary(&SPEC, &exe, &bin), Ok(false));
    std::fs::write(&exe, "build 3").unwrap();
    assert_eq!(copy_binary(&SPEC, &exe, &bin), Ok(true));
    assert_eq!(std::fs::read(&bin).unwrap(), b"build 3");
    assert_eq!(
        std::fs::read(prev_path(&SPEC, &bin)).unwrap(),
        b"build 2",
        "the build it replaced is kept"
    );
    assert_eq!(
        std::fs::read_dir(bin.parent().unwrap()).unwrap().count(),
        2,
        "no temp file left beside the binary and its previous build"
    );
    // The next build replaces the kept one.
    std::fs::write(&exe, "build 4").unwrap();
    assert_eq!(copy_binary(&SPEC, &exe, &bin), Ok(true));
    assert_eq!(std::fs::read(prev_path(&SPEC, &bin)).unwrap(), b"build 3");
    // Running from the installed copy: nothing to do.
    assert_eq!(copy_binary(&SPEC, &bin, &bin), Ok(false));
}

#[test]
fn a_symlinked_binary_is_refused_and_its_target_untouched() {
    let dir = tempfile::tempdir().unwrap();
    let exe = dir.path().join("exe");
    std::fs::write(&exe, "build").unwrap();
    let target = dir.path().join("target");
    std::fs::write(&target, "other").unwrap();
    let bin = dir.path().join("slice-merge");
    std::os::unix::fs::symlink(&target, &bin).unwrap();
    assert!(
        copy_binary(&SPEC, &exe, &bin)
            .unwrap_err()
            .contains("symbolic link")
    );
    assert_eq!(std::fs::read(&target).unwrap(), b"other");
}

#[test]
fn own_accepts_missing_and_own_paths_and_refuses_symlinks() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(own(&dir.path().join("missing")), Ok(()));
    assert_eq!(own(dir.path()), Ok(()));
    let link = dir.path().join("link");
    std::os::unix::fs::symlink(dir.path(), &link).unwrap();
    assert!(own(&link).unwrap_err().contains("symbolic link"));
    // A dangling link too.
    let dangling = dir.path().join("dangling");
    std::os::unix::fs::symlink(dir.path().join("nowhere"), &dangling).unwrap();
    assert!(own(&dangling).is_err());
}

#[test]
fn only_build_id_folders_are_cleared_from_staging() {
    let dir = tempfile::tempdir().unwrap();
    let own_id = "ab".repeat(32);
    let fresh_other_id = "12".repeat(32);
    let keep = [
        "AB".repeat(32),
        "ab".repeat(31),
        format!("{own_id}0"),
        "g".repeat(64),
        "slice-merge".into(),
    ];
    let own_dir = dir.path().join(&own_id);
    std::fs::create_dir_all(&own_dir).unwrap();
    std::fs::write(own_dir.join("slice-merge"), "bin").unwrap();
    let fresh_other = dir.path().join(&fresh_other_id);
    std::fs::create_dir_all(&fresh_other).unwrap();
    std::fs::write(fresh_other.join("slice-merge"), "other-bin").unwrap();
    for name in &keep {
        std::fs::create_dir(dir.path().join(name)).unwrap();
    }
    // A file named like an id, and a link to a folder outside, are left alone.
    let id2 = "cd".repeat(32);
    std::fs::write(dir.path().join(&id2), "").unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("precious"), "").unwrap();
    let id3 = "ef".repeat(32);
    std::os::unix::fs::symlink(outside.path(), dir.path().join(&id3)).unwrap();

    // Clears own folder immediately while leaving another client's fresh staging folder alone.
    clear_staging_with(dir.path(), "slice-merge", Some(&own_dir), STAGING_TTL);
    assert!(!own_dir.exists(), "own staging folder is cleared");
    assert!(
        fresh_other.join("slice-merge").exists(),
        "concurrent client's fresh staging folder is kept"
    );
    for name in keep.iter().chain([&id2, &id3]) {
        assert!(
            dir.path().join(name).symlink_metadata().is_ok(),
            "{name} kept"
        );
    }
    assert!(outside.path().join("precious").exists());

    // Once stale, another client's abandoned staging folder is reclaimed too; non-ids, files and links still stay.
    clear_staging_with(dir.path(), "slice-merge", None, Duration::ZERO);
    assert!(!fresh_other.exists(), "stale staging folder is cleared");
    for name in keep.iter().chain([&id2, &id3]) {
        assert!(
            dir.path().join(name).symlink_metadata().is_ok(),
            "{name} still kept"
        );
    }
    assert!(outside.path().join("precious").exists());

    // An in-flight `.upload.*` temp file inside `own` is never clobbered.
    let busy_own = dir.path().join("34".repeat(32));
    std::fs::create_dir_all(&busy_own).unwrap();
    std::fs::write(busy_own.join("slice-merge"), "bin").unwrap();
    std::fs::write(busy_own.join(".upload.999"), "partial").unwrap();
    clear_staging_with(dir.path(), "slice-merge", Some(&busy_own), STAGING_TTL);
    assert!(!busy_own.join("slice-merge").exists());
    assert!(
        busy_own.join(".upload.999").exists(),
        "in-flight upload temp file is kept"
    );

    clear_staging(&dir.path().join("missing"), "slice-merge");
}

#[test]
fn upgrade_lock_serializes_overlapping_operations() {
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("app/slice-app");
    let first = acquire_upgrade_lock(&bin).unwrap();
    let lock_path = dir.path().join("app").join(UPGRADE_LOCK);
    assert_eq!(
        std::fs::metadata(&lock_path)
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );

    let (started_tx, started_rx) = std::sync::mpsc::channel();
    let (acquired_tx, acquired_rx) = std::sync::mpsc::channel();
    let bin2 = bin.clone();
    let handle = std::thread::spawn(move || {
        started_tx.send(()).unwrap();
        let _second = acquire_upgrade_lock(&bin2).unwrap();
        acquired_tx.send(()).unwrap();
    });
    started_rx.recv().unwrap();
    assert!(
        acquired_rx
            .recv_timeout(Duration::from_millis(100))
            .is_err(),
        "second operation must wait while first holds the upgrade lock"
    );
    drop(first);
    acquired_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("second operation acquires the upgrade lock once released");
    handle.join().unwrap();

    // A symlinked lock file is refused.
    std::fs::remove_file(&lock_path).unwrap();
    std::os::unix::fs::symlink(dir.path().join("outside"), &lock_path).unwrap();
    assert!(
        acquire_upgrade_lock(&bin)
            .unwrap_err()
            .contains("symbolic link")
    );
}
