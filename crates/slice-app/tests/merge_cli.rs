//! The `pause`, `resume` and `log` commands, run as processes of the built binary.

use slice_merge::state::{self, Entry, Event};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const USAGE: &str = "usage: slice-app merge";

/// A temp dir holding a config whose state folder is inside it.
struct Setup {
    dir: tempfile::TempDir,
}

impl Setup {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let config = serde_json::json!({
            "app_id": 1,
            "key_path": dir.path().join("missing.pem"),
            "state_dir": dir.path().join("state"),
        });
        std::fs::write(dir.path().join("config.json"), config.to_string()).unwrap();
        Setup { dir }
    }

    fn state(&self) -> PathBuf {
        self.dir.path().join("state")
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_slice-app"))
            .arg("merge")
            .arg("--config")
            .arg(self.dir.path().join("config.json"))
            .args(args)
            .env("USER", "envuser")
            .output()
            .unwrap()
    }

    fn ok(&self, args: &[&str]) -> String {
        let out = self.run(args);
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    }

    fn log(&self, args: &[&str]) -> Vec<serde_json::Value> {
        let mut all = vec!["log"];
        all.extend_from_slice(args);
        self.ok(&all)
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }
}

fn kinds(entries: &[serde_json::Value]) -> Vec<(String, String)> {
    entries
        .iter()
        .map(|e| {
            (
                e["kind"].as_str().unwrap().to_string(),
                e["repo"].as_str().unwrap().to_string(),
            )
        })
        .collect()
}

#[test]
fn pausing_a_repository_is_logged_as_json() {
    let s = Setup::new();
    assert_eq!(
        s.ok(&["pause", "owner/name", "--by", "kk"]),
        "Paused owner/name\n"
    );
    let log = s.log(&["owner/name"]);
    assert_eq!(log.len(), 1);
    assert_eq!(log[0]["kind"], "pause");
    assert_eq!(log[0]["repo"], "owner/name");
    assert_eq!(log[0]["by"], "kk");
    assert!(log[0]["at"].as_i64().unwrap() > 1_700_000_000);
    let p = state::read_pause(&s.state()).unwrap();
    assert_eq!(p.for_repo("owner/name").unwrap().by, "kk");
    assert!(s.log(&["other/repo"]).is_empty());
}

#[test]
fn keep_updating_branches_is_written_to_the_pause() {
    let s = Setup::new();
    s.ok(&["pause", "o/a", "--by", "kk"]);
    s.ok(&["pause", "--keep-updating-branches", "--all", "--by", "kk"]);
    let p = state::read_pause(&s.state()).unwrap();
    assert!(p.all.unwrap().keep_updating_branches);
    assert!(!p.repos["o/a"].keep_updating_branches);
    for args in [
        &[
            "pause",
            "o/r",
            "--keep-updating-branches",
            "--keep-updating-branches",
        ][..],
        &["resume", "o/r", "--keep-updating-branches"],
    ] {
        let out = s.run(args);
        assert!(!out.status.success(), "{args:?}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains(USAGE),
            "{args:?}"
        );
    }
}

#[test]
fn by_defaults_to_the_user() {
    let s = Setup::new();
    s.ok(&["pause", "--by", "kk", "--all"]);
    s.ok(&["resume", "o/r"]);
    let log = s.log(&[]);
    assert_eq!(log[0]["by"], "kk");
    assert_eq!(log[1]["by"], "envuser");
}

#[test]
fn pausing_and_resuming_everything() {
    let s = Setup::new();
    s.ok(&["pause", "o/a"]);
    assert_eq!(s.ok(&["pause", "--all"]), "Paused every repository\n");
    let p = state::read_pause(&s.state()).unwrap();
    assert!(p.for_repo("x/y").is_some());
    assert_eq!(s.ok(&["resume", "--all"]), "Resumed every repository\n");
    assert_eq!(
        state::read_pause(&s.state()).unwrap(),
        state::Pause::default()
    );
    assert_eq!(
        kinds(&s.log(&["o/a"])),
        [
            ("pause".into(), "o/a".into()),
            ("pause".into(), "*".into()),
            ("resume".into(), "*".into())
        ]
    );
    assert_eq!(
        s.log(&["x/y"]).len(),
        2,
        "pauses of everything show everywhere"
    );
}

#[test]
fn bad_arguments_print_the_usage() {
    let s = Setup::new();
    for args in [
        &[][..],
        &["pause"],
        &["pause", "noslash"],
        &["pause", "o/r", "o/s"],
        &["pause", "o/r", "--all"],
        &["pause", "o/r", "--by"],
        &["pause", "o/r", "--by", "a", "--by", "b"],
        &["pause", "o/.."],
        &["pause", "../x"],
        &["pause", "./x"],
        &["resume", "../x"],
        &["log", "../x"],
        &["pause", " o/r"],
        &["resume", "a/b/c"],
        &["log", "o/a", "o/b"],
        &["frobnicate"],
        &["run", "extra"],
    ] {
        let out = s.run(args);
        assert!(!out.status.success(), "{args:?}");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains(USAGE), "{args:?}: {err}");
    }
    assert!(!s.state().join("pause.json").exists());
}

#[test]
fn log_takes_only_a_repository() {
    let s = Setup::new();
    s.ok(&["pause", "o/a"]);
    for args in [
        &["log", "--all"][..],
        &["log", "garbage"],
        &["log", " o/a"],
        &["log", "o/a "],
        &["log", ""],
        &["log", "a/b/c"],
        &["log", "o/.."],
    ] {
        let out = s.run(args);
        assert!(!out.status.success(), "{args:?}");
        assert!(out.stdout.is_empty(), "{args:?}");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains(USAGE), "{args:?}: {err}");
    }
    assert_eq!(s.log(&["o/a"]).len(), 1);
}

#[test]
fn bad_arguments_print_the_usage_even_without_a_config_file() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("no-config.json");
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_slice-app"))
            .arg("merge")
            .arg("--config")
            .arg(&missing)
            .args(args)
            .output()
            .unwrap()
    };
    for args in [
        &[][..],
        &["frobnicate"],
        &["run", "extra"],
        &["check", "extra"],
        &["pause"],
        &["pause", "noslash"],
        &["resume", "a/b/c"],
        &["log", "--all"],
        &["log", "o/a", "o/b"],
    ] {
        let out = run(args);
        assert!(!out.status.success(), "{args:?}");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains(USAGE), "{args:?}: {err}");
    }
    // Good arguments still need the config, and say which file is missing.
    for args in [&["pause", "o/r"][..], &["log"], &["log", "o/r"], &["check"]] {
        let out = run(args);
        assert!(!out.status.success(), "{args:?}");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(!err.contains(USAGE), "{args:?}: {err}");
        assert!(err.contains("no-config.json"), "{args:?}: {err}");
    }
    let out = Command::new(env!("CARGO_BIN_EXE_slice-app"))
        .args(["merge", "--config"])
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&out.stderr).contains(USAGE));
}

#[test]
fn a_blank_by_falls_back_to_the_user() {
    let s = Setup::new();
    s.ok(&["pause", "o/a", "--by", "   "]);
    s.ok(&["pause", "o/b", "--by", ""]);
    s.ok(&["resume", "o/a", "--by", "\t"]);
    let by: Vec<String> = s
        .log(&[])
        .iter()
        .map(|e| e["by"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(by, ["envuser", "envuser", "envuser"]);
    let p = state::read_pause(&s.state()).unwrap();
    assert_eq!(p.for_repo("o/b").unwrap().by, "envuser");
}

#[test]
fn a_blank_by_and_no_user_is_unknown() {
    let s = Setup::new();
    let out = Command::new(env!("CARGO_BIN_EXE_slice-app"))
        .arg("merge")
        .arg("--config")
        .arg(s.dir.path().join("config.json"))
        .args(["pause", "o/a", "--by", " "])
        .env_remove("USER")
        .output()
        .unwrap();
    assert!(out.status.success());
    assert_eq!(s.log(&[])[0]["by"], "unknown");
}

#[test]
fn a_broken_pause_file_fails_pause_with_its_name() {
    let s = Setup::new();
    std::fs::create_dir_all(s.state()).unwrap();
    std::fs::write(s.state().join("pause.json"), "{").unwrap();
    let out = s.run(&["pause", "o/r"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("pause.json"));
    s.ok(&["resume", "--all"]);
    s.ok(&["pause", "o/r"]);
}

#[test]
fn the_log_survives_a_restart() {
    let s = Setup::new();
    s.ok(&["pause", "o/r", "--by", "a"]);
    s.ok(&["resume", "o/r", "--by", "b"]);
    let entries = Entry {
        at: 9,
        repo: "o/r".into(),
        pr: Some(3),
        head: Some("abc".into()),
        event: Event::Merge {
            method: "squash".into(),
            outcome: "merged".into(),
            message: "Merged".into(),
            met: Vec::new(),
        },
    };
    state::append(&s.state(), &entries).unwrap();
    let log = s.log(&["o/r"]);
    assert_eq!(
        kinds(&log)[..2],
        [
            ("pause".into(), "o/r".into()),
            ("resume".into(), "o/r".into())
        ]
    );
    assert_eq!(log[2]["pr"], 3);
    assert_eq!(log[2]["outcome"], "merged");
    assert_eq!(s.log(&[]), log, "a second process reads the same log");
}

fn size(path: &Path) -> u64 {
    std::fs::metadata(path).unwrap().len()
}

#[test]
fn the_log_is_capped() {
    let s = Setup::new();
    let big = "x".repeat(32 * 1024);
    let mut at = 0;
    let mut written = 0;
    while written < 9 * 1024 * 1024 {
        at += 1;
        let e = Entry {
            at,
            repo: "o/r".into(),
            pr: None,
            head: None,
            event: Event::Error {
                message: big.clone(),
            },
        };
        state::append(&s.state(), &e).unwrap();
        written += big.len();
    }
    s.ok(&["pause", "o/r", "--by", "last"]);
    let cap = 4 * 1024 * 1024 + 64 * 1024;
    let old = size(&s.state().join("log.1.jsonl"));
    let new = size(&s.state().join("log.jsonl"));
    assert!(old <= cap && new <= cap, "{old} {new}");
    let log = s.log(&["o/r"]);
    let last = log.last().unwrap();
    assert_eq!(last["kind"], "pause");
    assert_eq!(last["by"], "last");
    assert_eq!(log[log.len() - 2]["at"], at, "the newest entries are kept");
    assert!(log[0]["at"].as_i64().unwrap() > 1, "the oldest are dropped");
}
