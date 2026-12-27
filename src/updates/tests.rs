use super::*;
use crate::state::{Route, SettingsTab};
use rune::{App, Env};

fn fixture(root: &Path) -> Controller {
    Controller::new(
        Build {
            number: 42,
            sha: "a".repeat(40),
        },
        Some(root.to_path_buf()),
    )
}

#[test]
fn updates_setting_persists_and_prevents_automatic_checks() {
    let dir = tempfile::tempdir().unwrap();
    let mut controller = fixture(dir.path());
    assert!(controller.auto);
    controller.next = f64::INFINITY;
    UPDATER.with(|u| u.replace(Some(controller)));
    let mut rt = App::new(crate::spec()).headless_runtime((960.0, 600.0), Env::new(true, 1.0));
    rt.update(|s, _| s.route = Route::Settings(SettingsTab::Account));
    rt.frame(0.0);
    rt.click("settings/tab/updates");
    rt.frame(0.1);
    assert!(rt.find("updates/check").is_some());
    assert!(rt.find("updates/logs/open").is_some());
    rt.click("updates/auto");
    rt.frame(0.1);
    assert!(!fixture(dir.path()).auto);
    assert!(!fixture(dir.path()).due(1000.0));
    rt.click("updates/auto");
    rt.frame(0.1);
    assert!(fixture(dir.path()).auto);
    UPDATER.with(|u| u.replace(None));
}

#[test]
fn running_app_blocks_swap_and_another_checker() {
    let dir = tempfile::tempdir().unwrap();
    let _running = lifecycle::lock(dir.path(), "running", true).unwrap();
    assert!(lifecycle::lock(dir.path(), "running", false).is_err());
    let _checking = lifecycle::lock(dir.path(), "checking", false).unwrap();
    assert!(lifecycle::lock(dir.path(), "checking", false).is_err());
}

#[test]
fn only_a_confirmed_check_without_a_cancel_applies_on_exit() {
    assert!(lifecycle::armed(&b"y"[..]));
    for input in [b"".as_slice(), b"n", b"yn", b"yy"] {
        assert!(!lifecycle::armed(input));
    }
}

#[cfg(target_os = "macos")]
#[test]
fn signed_package_updates_a_disposable_installation_and_rotates_backup() {
    let Some(package) = std::env::var_os("SLICE_TEST_PACKAGE").map(PathBuf::from) else {
        return;
    };

    use std::process::Command;
    let current = Build {
        number: std::env::var("SLICE_BUILD_NUMBER")
            .unwrap()
            .parse()
            .unwrap(),
        sha: std::env::var("SLICE_BUILD_SHA").unwrap(),
    };
    let root = tempfile::tempdir().unwrap();
    let home = root.path().canonicalize().unwrap();
    let applications = home.join("Applications");
    fs::create_dir(&applications).unwrap();
    let app = applications.join(APP_NAME);
    let backup = app.with_file_name(BACKUP_NAME);
    let archive = package.join("Slice.zip");
    let previous = Build {
        number: current.number - 1,
        sha: "d".repeat(40),
    };
    let build = |path: &Path| {
        let output = Command::new("/usr/bin/plutil")
            .args(["-extract", "CFBundleVersion", "raw", "-o", "-"])
            .arg(path.join("Contents/Info.plist"))
            .output()
            .unwrap();
        assert!(output.status.success());
        String::from_utf8(output.stdout)
            .unwrap()
            .trim()
            .parse::<u64>()
            .unwrap()
    };
    let run = |command: &mut Command| assert!(command.status().unwrap().success(), "{command:?}");
    run(Command::new("/usr/bin/unzip")
        .arg("-q")
        .arg(package.join("Slice.zip"))
        .arg("-d")
        .arg(&applications));
    assert_eq!(fs::read_dir(&applications).unwrap().count(), 1);
    run(Command::new("/usr/bin/diff")
        .arg("-r")
        .arg(package.join("Slice.app"))
        .arg(&app));
    // Prove the packaged helper starts, recognizes its path, and respects
    // the shared opt-out before attempting any authenticated requests.
    let updates = home.join("Library/Application Support/io.github.K1erans.Slice/Updates");
    fs::create_dir_all(&updates).unwrap();
    fs::write(updates.join("paused"), []).unwrap();
    let result = Command::new(app.join("Contents/MacOS/slice"))
        .arg(lifecycle::HELPER)
        .env_clear()
        .env("HOME", &home)
        .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
        .current_dir("/")
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let response: Result<Option<u64>, String> = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(response, Err("Automatic updates are paused.".into()));
    for (field, value) in [
        ("CFBundleVersion", previous.number.to_string()),
        ("SliceCommit", previous.sha.clone()),
    ] {
        run(Command::new("/usr/bin/plutil")
            .args(["-replace", field, "-string", &value])
            .arg(app.join("Contents/Info.plist")));
    }
    run(Command::new("/usr/bin/codesign")
        .args(["--force", "-s", "-", "--timestamp=none"])
        .arg(&app));
    let check = |rotate: bool| {
        if rotate {
            run(Command::new("/usr/bin/ditto").arg(&app).arg(&backup));
        }
        let stage = tempfile::tempdir_in(root.path()).unwrap();
        let staged = install::stage(&archive, stage.path(), &current, None).unwrap();
        assert!(install::apply(&app, &staged, &current, &current).is_err());
        assert_eq!(build(&app), previous.number);
        install::apply(&app, &staged, &previous, &current).unwrap();
        assert_eq!(build(&app), current.number);
        assert_eq!(build(&backup), previous.number);
        for path in [&app, &backup] {
            run(Command::new("/usr/bin/codesign")
                .args(["--verify", "--deep", "--strict"])
                .arg(path));
        }
    };
    // This package is ad-hoc signed. A real update must carry Slice's Developer ID.
    let unsigned = tempfile::tempdir_in(root.path()).unwrap();
    let refused = install::stage(&archive, unsigned.path(), &current, Some(install::DEVELOPER_ID));
    assert_eq!(refused.unwrap_err(), "Slice failed the macOS signature check.");
    let corrupt = tempfile::tempdir_in(root.path()).unwrap();
    let staged = install::stage(&archive, corrupt.path(), &current, None).unwrap();
    fs::write(
        corrupt
            .path()
            .join("Slice.app/Contents/Resources/Slice.icns"),
        "broken",
    )
    .unwrap();
    assert!(install::apply(&app, &staged, &previous, &current).is_err());
    assert_eq!(build(&app), previous.number);
    check(false);
    fs::remove_dir_all(&app).unwrap();
    fs::rename(&backup, &app).unwrap();
    check(true);
}

#[test]
fn pausing_one_copy_prevents_automatic_checks_in_another() {
    let dir = tempfile::tempdir().unwrap();
    let mut first = fixture(dir.path());
    let second = fixture(dir.path());
    assert!(second.due(0.0));
    first.toggle();
    assert!(!second.due(0.0));
    first.toggle();
    assert!(second.due(0.0));
}

#[test]
fn staging_is_private_even_if_the_user_directory_is_shared() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let workspace = lifecycle::workspace(dir.path()).unwrap();
    let mode = fs::metadata(workspace.path()).unwrap().permissions().mode();
    assert_eq!(mode & 0o077, 0);
}
