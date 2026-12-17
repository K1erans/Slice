//! Connector commands: output kept, background children not waited on, cancel and limits.
use super::*;
use std::sync::Arc;

fn sh(script: &str, limit_secs: u64) -> CommandRun {
    CommandRun {
        cwd: std::env::temp_dir(),
        argv: vec!["sh".into(), "-c".into(), script.into()],
        stdin: None,
        limit_secs,
    }
}

/// Whether process `pid` is still running.
fn alive(pid: &str) -> bool {
    Command::new("kill")
        .args(["-0", pid])
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

#[test]
fn a_background_child_holding_stdout_is_not_waited_for() {
    let start = Instant::now();
    let out = run(&sh("sleep 15 & echo hi", 3), &AtomicBool::new(false)).unwrap();
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "{:?}",
        start.elapsed()
    );
    assert_eq!((out.code, out.stdout.as_str()), (Some(0), "hi\n"));
}

#[test]
fn cancel_during_the_grace_still_stops() {
    let pid_file = std::env::temp_dir().join(format!("slice-exec-pid-{}", std::process::id()));
    let script = format!("sleep 15 & echo $! > '{}'; echo hi", pid_file.display());
    let cancel = Arc::new(AtomicBool::new(false));
    let setter = {
        let cancel = cancel.clone();
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(150));
            cancel.store(true, Ordering::Release);
        })
    };
    let start = Instant::now();
    let err = run(&sh(&script, 30), &cancel).unwrap_err();
    setter.join().unwrap();
    assert_eq!(err, "The connector was cancelled.");
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "{:?}",
        start.elapsed()
    );
    let pid = std::fs::read_to_string(&pid_file).unwrap();
    let _ = std::fs::remove_file(&pid_file);
    let start = Instant::now();
    while alive(pid.trim()) {
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "the background child was left running"
        );
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn an_argument_too_long_says_to_use_stdin() {
    let run_ = CommandRun {
        // Over Linux's limit for one argument on any page size, and macOS's 1 MiB for all of them.
        argv: vec!["true".into(), "x".repeat(4 << 20)],
        ..sh("", 5)
    };
    assert_eq!(
        run(&run_, &AtomicBool::new(false)).unwrap_err(),
        "The prompt is too long to pass as an argument. Use a Background connector without {prompt}, so the prompt goes on stdin."
    );
}
