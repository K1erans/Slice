use super::*;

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

fn job(home: &str) -> Job {
    Job {
        app: AppName::parse("octo").unwrap(),
        bin: PathBuf::from(home).join(slice_core::merge_app::BIN),
        config: PathBuf::from(home).join(".config/slice-merge/apps/octo/config.json"),
        state_dir: PathBuf::from(home).join(".local/state/slice-merge/apps/octo"),
    }
}

#[test]
fn the_unit_runs_the_binary_with_the_apps_config_and_restarts_it() {
    let text = unit(&SPEC, &job("/home/u")).unwrap();
    assert_eq!(
        text,
        "[Unit]\nDescription=Slice merge App octo\n\n[Service]\n\
         ExecStart=\"/home/u/.local/share/slice/app/slice-app\" merge --config \"/home/u/.config/slice-merge/apps/octo/config.json\" run\n\
         Restart=always\nRestartSec=10\n\n[Install]\nWantedBy=default.target\n"
    );
}

#[test]
fn unit_paths_with_spaces_percent_and_dollar_are_quoted_and_escaped() {
    let text = unit(&SPEC, &job("/home/my user/100%/$x")).unwrap();
    assert!(
        text.contains("ExecStart=\"/home/my user/100%%/$$x/.local/share/slice/app/slice-app\" merge --config \"/home/my user/100%%/$$x/"),
        "{text}"
    );
}

#[test]
fn paths_a_service_file_cant_hold_are_refused() {
    for home in [
        "/home/a\"b",
        "/home/a\\b",
        "/home/a\nb",
        "/home/a'b",
        "/home/a\u{7f}b",
        "relative",
    ] {
        let e = unit(&SPEC, &job(home)).unwrap_err();
        assert!(e.contains("character"), "{home:?}: {e}");
        assert!(plist(&SPEC, &job(home)).is_err(), "{home:?}");
    }
    assert!(unit(&SPEC, &job("/home/ünï cödé")).is_ok());
}

#[test]
fn the_plist_keeps_the_agent_alive_and_logs_to_the_state_folder_with_xml_escaped() {
    let text = plist(&SPEC, &job("/Users/a&b <c>")).unwrap();
    for part in [
        "<string>dev.slice.merge.octo</string>",
        "<string>/Users/a&amp;b &lt;c&gt;/.local/share/slice/app/slice-app</string>",
        "<string>merge</string>",
        "<string>--config</string>",
        "<key>KeepAlive</key>\n  <true/>",
        "<key>RunAtLoad</key>\n  <true/>",
        "<string>/Users/a&amp;b &lt;c&gt;/.local/state/slice-merge/apps/octo/service.log</string>",
    ] {
        assert!(text.contains(part), "{part} in {text}");
    }
    assert!(!text.contains("a&b"));
}

#[test]
fn systemctl_states_map_to_service() {
    let failed = |s: Service| matches!(s, Service::Failed { .. });
    assert_eq!(
        from_systemctl("ActiveState=active\nResult=success\n"),
        Service::Running
    );
    assert_eq!(
        from_systemctl("Result=success\nActiveState=activating"),
        Service::Running
    );
    assert_eq!(
        from_systemctl("ActiveState=inactive\nResult=success\n"),
        Service::Stopped
    );
    assert!(failed(from_systemctl(
        "ActiveState=activating\nResult=exit-code\n"
    )));
    let Service::Failed { detail } = from_systemctl("ActiveState=failed\nResult=core-dump\n")
    else {
        panic!("failed");
    };
    assert!(detail.contains("core-dump"), "{detail}");
    assert!(matches!(from_systemctl(""), Service::Unknown { .. }));
    assert!(matches!(from_systemctl("garbage"), Service::Unknown { .. }));
}

#[test]
fn launchctl_print_maps_to_service() {
    assert_eq!(
        from_launchctl("gui/501/x = {\n\tstate = running\n\tpid = 4\n}"),
        Service::Running
    );
    assert_eq!(
        from_launchctl("\tstate = not running\n\tlast exit code = (never exited)\n"),
        Service::Stopped
    );
    assert_eq!(
        from_launchctl("\tstate = waiting\n\tlast exit code = 0\n"),
        Service::Stopped
    );
    assert_eq!(
        from_launchctl("\tstate = not running\n\tlast exit code = 78: EX_CONFIG\n"),
        Service::Failed {
            detail: "it exited with 78: EX_CONFIG".into()
        }
    );
}

/// Writes an executable script through a child, not `fs::write`: a concurrent test's fork could hold our write handle
/// open and make running the script fail with ETXTBSY.
fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
    use std::io::Write;
    let path = dir.join(name);
    let mut writer = std::process::Command::new("/bin/sh")
        .args(["-c", "cat > \"$1\" && chmod 700 \"$1\"", "sh"])
        .arg(&path)
        .stdin(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = writer.stdin.take().unwrap();
    stdin
        .write_all(format!("#!/bin/sh\n{body}\n").as_bytes())
        .unwrap();
    drop(stdin);
    assert!(writer.wait().unwrap().success());
    path
}

#[test]
fn a_tool_gets_no_stdin_its_failure_is_its_last_error_line_and_a_hang_is_cut_off() {
    let dir = tempfile::tempdir().unwrap();
    let echo = script(
        dir.path(),
        "echo",
        "cat; echo \"out $*\"; echo first >&2; echo 'last words' >&2; exit 3",
    );
    let ran = call(&echo, &["a", "b"], Duration::from_secs(10)).unwrap();
    assert!(!ran.success);
    assert_eq!(ran.stdout, "out a b\n");
    assert_eq!(ran.ok().unwrap_err(), "echo a b failed: last words");

    let hang = script(dir.path(), "hang", "exec sleep 30");
    let started = Instant::now();
    let e = call(&hang, &[], Duration::from_millis(200)).unwrap_err();
    assert!(e.contains("didn't finish"), "{e}");
    assert!(started.elapsed() < Duration::from_secs(5));

    let e = call(&dir.path().join("missing"), &[], TIMEOUT).unwrap_err();
    assert!(e.starts_with("Can't run missing"), "{e}");
}

#[test]
fn a_child_left_holding_the_output_doesnt_outlast_the_timeout() {
    let dir = tempfile::tempdir().unwrap();
    let forks = script(dir.path(), "forks", "echo started; (sleep 20) & exit 0");
    let started = Instant::now();
    let ran = call(&forks, &[], Duration::from_millis(500)).unwrap();
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "{:?}",
        started.elapsed()
    );
    assert!(ran.success);
    assert_eq!(ran.stdout, "started\n");
}

#[test]
fn linger_reads_loginctl_on_systemd_and_is_none_on_launchd() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path().display();
    let loginctl = script(
        dir.path(),
        "loginctl",
        &format!(
            "echo \"$*\" >> {d}/calls\ncase $1 in show-user) [ -e {d}/on ] && echo Linger=yes || echo Linger=no ;; enable-linger) : > {d}/on ;; esac"
        ),
    );
    let tools = Tools {
        manager: Manager::Systemd,
        systemctl: dir.path().join("none"),
        loginctl: loginctl.clone(),
        launchctl: dir.path().join("none"),
        watch: std::time::Duration::ZERO,
    };
    assert_eq!(lingers(&tools), Some(false));
    assert_eq!(enable_linger(&tools), Some(true));
    let calls = std::fs::read_to_string(dir.path().join("calls")).unwrap();
    assert_eq!(
        calls,
        format!(
            "show-user {u} -p Linger\nshow-user {u} -p Linger\nenable-linger\nshow-user {u} -p Linger\n",
            u = uid()
        )
    );
    let broken = Tools {
        loginctl: dir.path().join("none"),
        ..tools.clone()
    };
    assert_eq!(enable_linger(&broken), None);

    // Launchd never queries or enables linger.
    let mac = Tools {
        manager: Manager::Launchd,
        loginctl,
        ..tools
    };
    assert_eq!(lingers(&mac), None);
    assert_eq!(enable_linger(&mac), None);
}

#[test]
fn launchd_answers_and_try_restart_follow_launchctl() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path().display();
    let launchctl = script(
        dir.path(),
        "launchctl",
        &format!(
            "echo \"$*\" >> {d}/calls\ncase \"$1\" in\n\
             print) if [ -e {d}/no-bus ]; then echo 'No gui domain' >&2; exit 1; fi; [ -e {d}/out ] && cat {d}/out || echo 'state = running' ;;\n\
             bootstrap) if [ -e {d}/old ]; then echo 'bootstrap failed' >&2; exit 1; fi ;;\n\
             esac\nexit 0"
        ),
    );
    let tools = Tools {
        manager: Manager::Launchd,
        systemctl: dir.path().join("none"),
        loginctl: dir.path().join("none"),
        launchctl,
        watch: std::time::Duration::ZERO,
    };
    assert_eq!(answers(&SPEC, &tools), Ok(()));
    std::fs::write(dir.path().join("no-bus"), "").unwrap();
    assert!(answers(&SPEC, &tools).unwrap_err().contains("No gui domain"));
    std::fs::remove_file(dir.path().join("no-bus")).unwrap();

    // load() falls back to unload/load -w when bootstrap fails.
    let plist_path = dir.path().join("dev.slice.merge.octo.plist");
    std::fs::write(&plist_path, "<plist/>").unwrap();
    std::fs::write(dir.path().join("old"), "").unwrap();
    let app = AppName::parse("octo").unwrap();
    assert_eq!(load(&SPEC, &app, &plist_path, &tools), Ok(()));
    let calls = std::fs::read_to_string(dir.path().join("calls")).unwrap();
    assert!(calls.contains("bootstrap gui/"), "{calls}");
    assert!(calls.contains("load -w "), "{calls}");
}

fn ran(success: bool, stderr: &str) -> Result<Ran, String> {
    Ok(Ran {
        what: "launchctl x".into(),
        success,
        stdout: String::new(),
        stderr: stderr.into(),
    })
}

#[test]
fn a_bootout_that_fails_counts_only_when_launchctl_print_finds_the_agent_not_loaded() {
    // Booted out: done, without asking again.
    assert_eq!(booted_out(ran(true, ""), || panic!("not asked")), Ok(()));
    // Failed, but the agent isn't loaded: nothing runs.
    assert_eq!(
        booted_out(ran(false, "Boot-out failed: 3: No such process"), || ran(
            false,
            "Could not find service"
        )),
        Ok(())
    );
    // Failed and still loaded: the error.
    let e = booted_out(ran(false, "Boot-out failed: 5: Input/output error"), || {
        ran(true, "")
    })
    .unwrap_err();
    assert!(e.contains("Input/output error"), "{e}");
    // Failed, and print can't say: the error too.
    let e = booted_out(Err("launchctl can't run".into()), || {
        Err("launchctl didn't answer in time".into())
    })
    .unwrap_err();
    assert!(e.contains("launchctl can't run"), "{e}");
}
