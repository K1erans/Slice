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

#[test]
fn a_recorded_poll_is_written_whole_0600_and_read_back() {
    let dir = tempfile::tempdir().unwrap();
    let state_dir = dir.path().join("state");
    assert_eq!(read_record(&state_dir), Ok(None));
    let record = PollRecord {
        at: 17,
        error: Some("rate limited".into()),
    };
    record_poll(&state_dir, &record).unwrap();
    record_poll(
        &state_dir,
        &PollRecord {
            at: 18,
            error: None,
        },
    )
    .unwrap();
    assert_eq!(
        read_record(&state_dir),
        Ok(Some(PollRecord {
            at: 18,
            error: None
        }))
    );
    let path = state_dir.join("status.json");
    assert_eq!(
        std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        std::fs::read_dir(&state_dir).unwrap().count(),
        1,
        "no temp file left"
    );

    std::fs::write(&path, "{\"at\": \"x\"}").unwrap();
    assert!(read_record(&state_dir).unwrap_err().contains("status.json"));
}

#[test]
fn recording_into_a_path_that_isnt_a_folder_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("file");
    std::fs::write(&file, "").unwrap();
    assert!(record_poll(&file, &PollRecord::default()).is_err());
}

#[test]
fn the_app_is_named_by_its_installed_state_folder_else_default_app() {
    assert_eq!(
        crate::paths::app_of(&SPEC, Path::new("/s/slice-merge/apps/octo-app")).as_str(),
        "octo-app"
    );
    for other in ["/s/slice-merge", "/s/apps/Bad Name", "/"] {
        assert_eq!(
            crate::paths::app_of(&SPEC, Path::new(other)).as_str(),
            "slice-merge",
            "{other}"
        );
    }
}

#[test]
fn status_never_fails_and_reports_what_it_could_not_read() {
    let dir = tempfile::tempdir().unwrap();
    let state_dir = dir.path().join("state");
    let missing = dir.path().join("none");
    let tools = Tools {
        manager: crate::service::Manager::native(),
        systemctl: missing.clone(),
        loginctl: missing.clone(),
        launchctl: missing,
        watch: std::time::Duration::ZERO,
    };
    let status = read_with(&SPEC, 1, &state_dir, 7, "0.1.0", None, 99, &tools);
    assert_eq!(status.interval_secs, 7);
    assert_eq!(status.now, 99);
    assert_eq!(status.last_poll, None);
    assert_eq!(status.last_error, None);
    assert_eq!(status.linger, None);
    assert_eq!(status.pause, Pause::default());

    pause::pause(&SPEC, &state_dir, Some("o/r"), "kk", false, 5).unwrap();
    record_poll(
        &state_dir,
        &PollRecord {
            at: 90,
            error: None,
        },
    )
    .unwrap();
    let status = read_with(&SPEC, 1, &state_dir, 7, "0.1.0", None, 99, &tools);
    assert_eq!(status.last_poll, Some(90));
    assert!(status.pause.for_repo("o/r").is_some());
}

#[test]
fn a_broken_pause_file_shows_as_paused_and_leaves_the_polls_error_alone() {
    let dir = tempfile::tempdir().unwrap();
    let state_dir = dir.path().join("state");
    let missing = dir.path().join("none");
    let tools = Tools {
        manager: crate::service::Manager::native(),
        systemctl: missing.clone(),
        loginctl: missing.clone(),
        launchctl: missing,
        watch: std::time::Duration::ZERO,
    };
    std::fs::create_dir_all(&state_dir).unwrap();
    std::fs::write(state_dir.join("pause.json"), "{").unwrap();
    let long = format!("{} Run slice-merge resume --all.", "x".repeat(300));
    for error in [None, Some("x".to_string()), Some(long)] {
        record_poll(
            &state_dir,
            &PollRecord {
                at: 90,
                error: error.clone(),
            },
        )
        .unwrap();
        let status = read_with(&SPEC, 1, &state_dir, 30, "0.1.0", None, 99, &tools);
        assert_eq!(status.last_poll, Some(90));
        assert_eq!(status.last_error, error, "the poll's own error, whole");
        assert_eq!(status.pause.all.unwrap().by, UNREADABLE_PAUSE);
    }

    std::fs::write(state_dir.join("status.json"), "not json").unwrap();
    let status = read_with(&SPEC, 1, &state_dir, 30, "0.1.0", None, 99, &tools);
    assert_eq!(status.last_poll, None);
    let error = status.last_error.unwrap();
    assert!(
        error.starts_with("The poll record ") && error.contains("status.json"),
        "{error}"
    );
}

#[test]
fn the_pause_lines_say_who_paused_what_and_whether_branches_are_still_updated() {
    let mut pause = Pause::default();
    assert!(pause_lines(&pause).is_empty());
    pause.repos.insert(
        "o/r".into(),
        Pauser {
            by: "ann".into(),
            at: 1,
            keep_updating_branches: true,
        },
    );
    pause.all = Some(Pauser {
        by: "kk".into(),
        at: 2,
        keep_updating_branches: false,
    });
    assert_eq!(
        pause_lines(&pause),
        [
            "Every repository is paused by kk.",
            "o/r is paused by ann. Branches are still brought up to date.",
        ]
    );
}
