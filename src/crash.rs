//! A log on this computer each time Slice's own code panics, so a crash can be traced afterwards.
//! Logs never leave the computer. A crash outside Rust (a bad memory access in a system library,
//! say) skips the hook; macOS keeps its own report of those in `~/Library/Logs/DiagnosticReports`.

use std::backtrace::Backtrace;
use std::fs;
use std::panic::PanicHookInfo;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// Logs kept, and the most one run writes, so a panic that repeats can't fill the disk.
const KEEP: usize = 20;

/// `~/Library/Logs/Slice` on a Mac, else `slice/logs` in the XDG state folder.
fn dir() -> Option<PathBuf> {
    let absolute = |name: &str| std::env::var_os(name).map(PathBuf::from).filter(|p| p.is_absolute());
    if cfg!(target_os = "macos") {
        return Some(absolute("HOME")?.join("Library/Logs/Slice"));
    }
    let state = absolute("XDG_STATE_HOME").or_else(|| Some(absolute("HOME")?.join(".local/state")))?;
    Some(state.join("slice/logs"))
}

/// Logs every panic from here on, after the usual message on stderr.
pub fn install() {
    if let Some(dir) = dir() {
        install_in(dir);
    }
}

fn install_in(dir: PathBuf) {
    static WRITTEN: AtomicUsize = AtomicUsize::new(0);
    let before = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        before(info);
        let n = WRITTEN.fetch_add(1, Ordering::Relaxed);
        if n >= KEEP {
            return;
        }
        // Nothing here may panic: a panic in the hook aborts Slice.
        let (day, time) = utc(SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs()));
        let name = format!("crash-{day}-{}-{}-{n:02}.log", time.replace(':', ""), std::process::id());
        let report = report(info, &format!("{day} {time} UTC"), &Backtrace::force_capture());
        if crate::private_file::write(&dir.join(name), report.as_bytes()).is_ok() {
            prune(&dir);
        }
    }));
}

/// The date and the time of day, in UTC.
fn utc(secs: u64) -> (String, String) {
    let s = secs % 86_400;
    (crate::autowiki::custom::date_of(secs), format!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60))
}

fn report(info: &PanicHookInfo, when: &str, trace: &Backtrace) -> String {
    let build = crate::merge_app::build().map_or_else(
        || format!("development build {}", env!("CARGO_PKG_VERSION")),
        |b| format!("build {} ({})", b.number, b.sha),
    );
    let thread = std::thread::current();
    format!(
        "Slice {build}\n{} {}\n{when}\nThread: {}\nAt: {}\n\n{}\n\n{trace}\n",
        std::env::consts::OS,
        std::env::consts::ARCH,
        thread.name().unwrap_or("unnamed"),
        info.location().map_or_else(|| "unknown".into(), ToString::to_string),
        info.payload_as_str().unwrap_or("The panic had no message."),
    )
}

/// Deletes all but the newest [`KEEP`] logs. Their names sort by time.
fn prune(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    let mut logs: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("crash-") && n.ends_with(".log"))
        })
        .collect();
    logs.sort();
    for old in logs.iter().rev().skip(KEEP) {
        let _ = fs::remove_file(old);
    }
}

/// Shows the logs folder in Finder or the file manager, creating it if nothing has crashed yet.
pub fn open_folder() -> std::io::Result<()> {
    let dir = dir().ok_or(std::io::ErrorKind::NotFound)?;
    fs::create_dir_all(&dir)?;
    let opener = if cfg!(target_os = "macos") { "/usr/bin/open" } else { "xdg-open" };
    let mut child = std::process::Command::new(opener).arg(dir).spawn()?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHILD: &str = "SLICE_CRASH_TEST_DIR";

    #[test]
    fn a_panic_leaves_a_private_log_that_names_the_place_and_the_thread() {
        // The hook is process-wide, so the panic happens in a copy of this test.
        if let Some(dir) = std::env::var_os(CHILD) {
            install_in(dir.into());
            let worker = std::thread::Builder::new().name("diff-worker".into());
            let result = worker.spawn(|| panic!("no line {}", 41)).unwrap().join();
            assert!(result.is_err());
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let logs = dir.path().join("Logs/Slice");
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "crash::tests::a_panic_leaves_a_private_log_that_names_the_place_and_the_thread"])
            .env(CHILD, &logs)
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        let files: Vec<_> = fs::read_dir(&logs).unwrap().map(|e| e.unwrap().path()).collect();
        let [log] = files.as_slice() else { panic!("{files:?}") };
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(fs::metadata(log).unwrap().permissions().mode() & 0o777, 0o600);
        let text = fs::read_to_string(log).unwrap();
        for part in ["Slice ", "Thread: diff-worker\n", "At: src/crash.rs:", "\nno line 41\n", "crash::tests::"] {
            assert!(text.contains(part), "{part:?} in {text}");
        }
    }

    #[test]
    fn only_the_newest_logs_are_kept_and_other_files_are_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a-note.txt"), "mine").unwrap();
        for day in 1..=KEEP + 2 {
            fs::write(dir.path().join(format!("crash-2026-12-{day:02}-000000-7-00.log")), "").unwrap();
        }
        prune(dir.path());
        assert!(dir.path().join("a-note.txt").exists());
        assert!(!dir.path().join("crash-2026-12-02-000000-7-00.log").exists());
        assert!(dir.path().join("crash-2026-12-03-000000-7-00.log").exists());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), KEEP + 1);
    }

    #[test]
    fn times_are_utc() {
        assert_eq!(utc(1_798_334_139), ("2026-12-27".into(), "01:15:39".into()));
    }
}
