use super::*;
use std::fs;
use std::os::unix::fs::PermissionsExt;

fn mode(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

fn names(dir: &Path) -> Vec<String> {
    let mut out: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    out.sort();
    out
}

fn entry(at: i64, repo: &str, message: &str) -> Entry {
    Entry {
        at,
        repo: repo.into(),
        pr: Some(7),
        head: Some("abc".into()),
        event: Event::Error {
            message: message.into(),
        },
    }
}

fn parsed(lines: &[String]) -> Vec<Entry> {
    lines
        .iter()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

#[test]
fn a_missing_folder_or_file_pauses_nothing() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(read_pause(dir.path()).unwrap(), Pause::default());
    assert_eq!(
        read_pause(&dir.path().join("not/yet")).unwrap(),
        Pause::default()
    );
}

#[test]
fn pausing_a_repository_creates_a_private_folder_and_file() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("state/deep");
    pause(&dir, Some("o/r"), "kk", false, 100).unwrap();
    assert_eq!(mode(&dir), 0o700);
    assert_eq!(mode(&dir.join("pause.json")), 0o600);
    assert_eq!(
        names(&dir),
        ["lock", "pause.json"],
        "no temp file is left behind"
    );
    assert_eq!(mode(&dir.join("lock")), 0o600);
    let p = read_pause(&dir).unwrap();
    let kk = Pauser {
        by: "kk".into(),
        at: 100,
        keep_updating_branches: false,
    };
    assert_eq!(p.for_repo("o/r"), Some(&kk));
    assert_eq!(p.for_repo("o/other"), None);
    assert_eq!(p.for_repo("O/R"), Some(&kk), "GitHub names ignore case");
    assert_eq!(p.for_repo(" o/r"), None);
}

#[test]
fn the_file_matches_the_contracts_shape() {
    let dir = tempfile::tempdir().unwrap();
    pause(dir.path(), Some("o/r"), "kk", false, 5).unwrap();
    let v: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(dir.path().join("pause.json")).unwrap()).unwrap();
    assert_eq!(
        v,
        serde_json::json!({"all": null, "repos": {"o/r": {"by": "kk", "at": 5}}})
    );
}

#[test]
fn pausing_everything_wins_over_a_repository() {
    let dir = tempfile::tempdir().unwrap();
    pause(dir.path(), Some("o/r"), "a", false, 1).unwrap();
    pause(dir.path(), None, "b", false, 2).unwrap();
    let p = read_pause(dir.path()).unwrap();
    assert_eq!(p.for_repo("o/r").unwrap().by, "b");
    assert_eq!(p.for_repo("any/thing").unwrap().by, "b");
    assert_eq!(p.repos.len(), 1, "the repository's own pause is kept");
}

#[test]
fn pausing_twice_keeps_the_latest_pauser() {
    let dir = tempfile::tempdir().unwrap();
    pause(dir.path(), Some("o/r"), "a", false, 1).unwrap();
    pause(dir.path(), Some("o/r"), "b", false, 2).unwrap();
    let p = read_pause(dir.path()).unwrap();
    assert_eq!(p.repos.len(), 1);
    assert_eq!(
        p.for_repo("o/r"),
        Some(&Pauser {
            by: "b".into(),
            at: 2,
            keep_updating_branches: false,
        })
    );
}

#[test]
fn resuming_a_repository_leaves_the_others_and_everything_paused() {
    let dir = tempfile::tempdir().unwrap();
    pause(dir.path(), Some("o/a"), "kk", false, 1).unwrap();
    pause(dir.path(), Some("o/b"), "kk", false, 1).unwrap();
    resume(dir.path(), Some("o/a")).unwrap();
    let p = read_pause(dir.path()).unwrap();
    assert_eq!(p.for_repo("o/a"), None);
    assert!(p.for_repo("o/b").is_some());

    pause(dir.path(), None, "kk", false, 2).unwrap();
    resume(dir.path(), Some("o/b")).unwrap();
    assert!(
        read_pause(dir.path()).unwrap().for_repo("o/b").is_some(),
        "a pause of everything still holds"
    );
}

#[test]
fn resuming_everything_clears_every_pause() {
    let dir = tempfile::tempdir().unwrap();
    pause(dir.path(), Some("o/a"), "kk", false, 1).unwrap();
    pause(dir.path(), None, "kk", false, 1).unwrap();
    resume(dir.path(), None).unwrap();
    assert_eq!(read_pause(dir.path()).unwrap(), Pause::default());
}

#[test]
fn resuming_what_isnt_paused_is_fine() {
    let dir = tempfile::tempdir().unwrap();
    resume(dir.path(), Some("o/a")).unwrap();
    resume(dir.path(), None).unwrap();
    assert_eq!(read_pause(dir.path()).unwrap(), Pause::default());
}

#[test]
fn a_broken_pause_file_is_an_error_naming_it() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("pause.json");
    for bad in ["", "   ", "{", "not json", r#"{"all": 3}"#, "\u{0}\u{1}"] {
        fs::write(&file, bad).unwrap();
        let e = read_pause(dir.path()).unwrap_err();
        assert!(e.contains(&file.display().to_string()), "{bad:?}: {e}");
    }
}

#[test]
fn a_broken_pause_file_isnt_overwritten_by_pause_or_a_repository_resume() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("pause.json");
    fs::write(&file, "{").unwrap();
    assert!(pause(dir.path(), Some("o/r"), "kk", false, 1).is_err());
    assert!(resume(dir.path(), Some("o/r")).is_err());
    assert_eq!(fs::read_to_string(&file).unwrap(), "{");
    resume(dir.path(), None).unwrap();
    assert_eq!(read_pause(dir.path()).unwrap(), Pause::default());
}

#[test]
fn a_pause_file_that_is_a_folder_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("pause.json")).unwrap();
    assert!(read_pause(dir.path()).is_err());
}

#[test]
fn the_log_starts_empty() {
    let dir = tempfile::tempdir().unwrap();
    assert!(read_log(dir.path(), None).unwrap().is_empty());
    assert!(
        read_log(&dir.path().join("missing"), Some("o/r"))
            .unwrap()
            .is_empty()
    );
}

#[test]
fn entries_come_back_oldest_first_as_json_lines() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("state");
    let entries = [entry(1, "o/a", "one"), entry(2, "o/b", "two\nlines")];
    for e in &entries {
        append(&dir, e).unwrap();
    }
    assert_eq!(mode(&dir), 0o700);
    assert_eq!(mode(&dir.join("log.jsonl")), 0o600);
    let lines = read_log(&dir, None).unwrap();
    assert!(lines.iter().all(|l| !l.contains('\n')));
    assert_eq!(parsed(&lines), entries);
}

#[test]
fn every_event_round_trips() {
    let dir = tempfile::tempdir().unwrap();
    let events = [
        Event::Verdict {
            verdict: "ready".into(),
            rule: Some("docs".into()),
            reasons: vec!["a".into()],
        },
        Event::Verdict {
            verdict: "none".into(),
            rule: None,
            reasons: vec![],
        },
        Event::Merge {
            method: "squash".into(),
            outcome: "merged".into(),
            message: "ok".into(),
            met: Vec::new(),
        },
        Event::UpdateBranch {
            outcome: "requested".into(),
            message: String::new(),
        },
        Event::Pause { by: "kk".into() },
        Event::Resume { by: "kk".into() },
        Event::Error {
            message: "\"quoted\" ünïcode".into(),
        },
    ];
    let entries: Vec<Entry> = events
        .into_iter()
        .map(|event| Entry {
            at: 1,
            repo: "o/r".into(),
            pr: None,
            head: None,
            event,
        })
        .collect();
    for e in &entries {
        append(dir.path(), e).unwrap();
    }
    assert_eq!(parsed(&read_log(dir.path(), None).unwrap()), entries);
}

#[test]
fn a_repositorys_log_holds_its_own_entries_and_pauses_of_everything() {
    let dir = tempfile::tempdir().unwrap();
    append(dir.path(), &entry(1, "o/a", "a")).unwrap();
    append(dir.path(), &entry(2, "o/b", "b")).unwrap();
    append(dir.path(), &entry(3, "*", "all")).unwrap();
    append(dir.path(), &entry(4, "o/ab", "prefix")).unwrap();
    let a: Vec<i64> = parsed(&read_log(dir.path(), Some("o/a")).unwrap())
        .iter()
        .map(|e| e.at)
        .collect();
    assert_eq!(a, [1, 3]);
    assert_eq!(read_log(dir.path(), None).unwrap().len(), 4);
    assert_eq!(
        read_log(dir.path(), Some(" o/a")).unwrap().len(),
        1,
        "only `*`"
    );
}

#[test]
fn blank_and_torn_lines_are_skipped() {
    let dir = tempfile::tempdir().unwrap();
    append(dir.path(), &entry(1, "o/a", "a")).unwrap();
    let file = dir.path().join("log.jsonl");
    let mut text = fs::read(&file).unwrap();
    text.extend_from_slice(b"\n   \n{\"at\": 2, \"repo\": \"o/a\", \"ki\n\xff\xfe\n[1]\n\"str\"\n");
    fs::write(&file, &text).unwrap();
    append(dir.path(), &entry(3, "o/a", "c")).unwrap();
    let got: Vec<i64> = parsed(&read_log(dir.path(), Some("o/a")).unwrap())
        .iter()
        .map(|e| e.at)
        .collect();
    assert_eq!(got, [1, 3]);
    assert_eq!(read_log(dir.path(), None).unwrap().len(), 2);
}

#[test]
fn a_torn_last_line_without_a_newline_doesnt_swallow_the_next_entry() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("log.jsonl"), "{\"at\": 1, \"re").unwrap();
    append(dir.path(), &entry(2, "o/a", "b")).unwrap();
    let got = parsed(&read_log(dir.path(), None).unwrap());
    assert_eq!(got, [entry(2, "o/a", "b")]);
}

#[test]
fn a_full_log_rotates_and_the_older_file_is_read_first() {
    let dir = tempfile::tempdir().unwrap();
    let big = "x".repeat(64 * 1024);
    let mut at = 0;
    while !dir.path().join("log.1.jsonl").exists() {
        at += 1;
        append(dir.path(), &entry(at, "o/a", &big)).unwrap();
    }
    let rotated = fs::metadata(dir.path().join("log.1.jsonl")).unwrap().len();
    assert!(rotated >= LOG_CAP, "rotated at {rotated}");
    assert!(rotated < LOG_CAP + 70 * 1024);
    assert_eq!(mode(&dir.path().join("log.jsonl")), 0o600);
    let ats: Vec<i64> = parsed(&read_log(dir.path(), None).unwrap())
        .iter()
        .map(|e| e.at)
        .collect();
    assert_eq!(ats, (1..=at).collect::<Vec<_>>());
}

#[test]
fn a_log_that_is_a_folder_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("log.jsonl")).unwrap();
    assert!(append(dir.path(), &entry(1, "o/a", "a")).is_err());
    let e = read_log(dir.path(), None).unwrap_err();
    assert!(e.contains("log.jsonl"), "{e}");
}

#[test]
fn two_writers_appending_across_the_rotation_keep_every_line() {
    // Each round starts a log just under the cap, so both threads race to rotate it.
    for round in 0..10 {
        let dir = tempfile::tempdir().unwrap();
        let pad = "x".repeat(LOG_CAP as usize - 200);
        append(dir.path(), &entry(0, "o/pad", &pad)).unwrap();
        let barrier = std::sync::Barrier::new(2);
        std::thread::scope(|s| {
            for t in 0..2 {
                let (dir, barrier) = (dir.path(), &barrier);
                s.spawn(move || {
                    barrier.wait();
                    for i in 0..200 {
                        append(dir, &entry(t * 1_000 + i, "o/a", "line")).unwrap();
                    }
                });
            }
        });
        let lines = read_log(dir.path(), None).unwrap();
        assert_eq!(lines.len(), 401, "round {round}");
        let mut ats: Vec<i64> = parsed(&lines).iter().map(|e| e.at).collect();
        ats.sort();
        let mut want: Vec<i64> = std::iter::once(0)
            .chain(0..200)
            .chain(1_000..1_200)
            .collect();
        want.sort();
        assert_eq!(ats, want, "round {round}");
    }
}

#[test]
fn two_writers_pausing_at_once_lose_no_pause() {
    let dir = tempfile::tempdir().unwrap();
    let barrier = std::sync::Barrier::new(2);
    std::thread::scope(|s| {
        for t in 0..2 {
            let (dir, barrier) = (dir.path(), &barrier);
            s.spawn(move || {
                barrier.wait();
                for i in 0..50 {
                    pause(dir, Some(&format!("o/r{t}-{i}")), "kk", false, 1).unwrap();
                }
            });
        }
    });
    assert_eq!(read_pause(dir.path()).unwrap().repos.len(), 100);
}

#[test]
fn a_resume_racing_pauses_removes_only_its_repository() {
    let dir = tempfile::tempdir().unwrap();
    pause(dir.path(), Some("o/gone"), "kk", false, 1).unwrap();
    let barrier = std::sync::Barrier::new(2);
    std::thread::scope(|s| {
        let d = dir.path();
        let b = &barrier;
        s.spawn(move || {
            b.wait();
            for i in 0..50 {
                pause(d, Some(&format!("o/r{i}")), "kk", false, 1).unwrap();
            }
        });
        s.spawn(move || {
            b.wait();
            resume(d, Some("o/gone")).unwrap();
        });
    });
    let p = read_pause(dir.path()).unwrap();
    assert_eq!(p.repos.len(), 50);
    assert!(!p.repos.contains_key("o/gone"));
}

#[test]
fn repository_names_match_whatever_their_case() {
    let dir = tempfile::tempdir().unwrap();
    pause(dir.path(), Some("K1erans/Mila"), "kk", false, 1).unwrap();
    let state = read_pause(dir.path()).unwrap();
    assert_eq!(
        state.for_repo("k1erans/mila").map(|p| p.by.as_str()),
        Some("kk")
    );
    assert_eq!(
        state.for_repo("K1ERANS/MILA").map(|p| p.by.as_str()),
        Some("kk")
    );
    assert_eq!(
        state.for_repo("k1erans/milа"),
        None,
        "a Cyrillic а is another name"
    );
    // Stored lowercased, and a second pause in another case replaces the first.
    pause(dir.path(), Some("k1erans/MILA"), "ann", false, 2).unwrap();
    let state = read_pause(dir.path()).unwrap();
    assert_eq!(state.repos.keys().collect::<Vec<_>>(), ["k1erans/mila"]);
    assert_eq!(state.repos["k1erans/mila"].by, "ann");
    resume(dir.path(), Some("K1ERANS/mila")).unwrap();
    assert_eq!(read_pause(dir.path()).unwrap(), Pause::default());
}

#[test]
fn a_mixed_case_name_from_an_older_file_still_pauses_and_resumes() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join(PAUSE),
        r#"{"all": null, "repos": {"K1erans/Mila": {"by": "kk", "at": 1}}}"#,
    )
    .unwrap();
    let state = read_pause(dir.path()).unwrap();
    assert_eq!(
        state.for_repo("k1erans/mila").map(|p| p.by.as_str()),
        Some("kk")
    );
    resume(dir.path(), Some("k1erans/mila")).unwrap();
    assert!(read_pause(dir.path()).unwrap().repos.is_empty());
}

#[test]
fn the_log_for_a_repository_ignores_case() {
    let dir = tempfile::tempdir().unwrap();
    append(dir.path(), &entry(1, "K1erans/Mila", "one")).unwrap();
    append(dir.path(), &entry(2, "k1erans/mila", "two")).unwrap();
    append(dir.path(), &entry(3, "k1erans/other", "three")).unwrap();
    append(dir.path(), &entry(4, EVERY_REPO, "four")).unwrap();
    let ats: Vec<i64> = parsed(&read_log(dir.path(), Some("K1ERANS/mila")).unwrap())
        .iter()
        .map(|e| e.at)
        .collect();
    assert_eq!(ats, [1, 2, 4]);
}

#[test]
fn a_pause_that_keeps_updating_branches_says_so_in_the_file() {
    let dir = tempfile::tempdir().unwrap();
    pause(dir.path(), None, "kk", true, 5).unwrap();
    let v: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(dir.path().join("pause.json")).unwrap()).unwrap();
    assert_eq!(
        v,
        serde_json::json!({"all": {"by": "kk", "at": 5, "keep_updating_branches": true}, "repos": {}})
    );
    assert!(
        read_pause(dir.path())
            .unwrap()
            .for_repo("o/r")
            .unwrap()
            .keep_updating_branches
    );
}

// ---- heads seen ----

#[test]
fn a_head_keeps_the_time_it_was_first_seen_until_it_changes() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state");
    let mut heads = HeadsSeen::load(&state);
    assert_eq!(heads.see("o/r", 1, "h1", 100), 100);
    assert_eq!(heads.see("o/r", 1, "h1", 200), 100);
    assert_eq!(heads.see("o/r", 2, "h1", 150), 150, "per pull request");
    assert_eq!(heads.see("o/s", 1, "h1", 160), 160, "per repository");
    heads.save(&state).unwrap();
    assert_eq!(mode(&state.join("heads.json")), 0o600);
    let mut again = HeadsSeen::load(&state);
    assert_eq!(again.see("o/r", 1, "h1", 300), 100);
    assert_eq!(
        again.see("o/r", 1, "h2", 300),
        300,
        "a new head starts again"
    );
    assert_eq!(
        again.see("o/r", 1, "h1", 400),
        400,
        "an old head that comes back too"
    );
}

#[test]
fn closed_pull_requests_are_forgotten_and_the_file_written_only_on_change() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state");
    let mut heads = HeadsSeen::load(&state);
    heads.see("o/r", 1, "h1", 100);
    heads.see("o/r", 2, "h2", 100);
    heads.save(&state).unwrap();
    fs::remove_file(state.join("heads.json")).unwrap();
    heads.save(&state).unwrap();
    assert!(!state.join("heads.json").exists(), "nothing changed");
    heads.retain(|repo, pr| repo != "o/r" || pr != 2);
    heads.save(&state).unwrap();
    let mut again = HeadsSeen::load(&state);
    assert_eq!(again.see("o/r", 1, "h1", 500), 100);
    assert_eq!(again.see("o/r", 2, "h2", 500), 500);
}

#[test]
fn past_the_cap_the_longest_seen_head_is_forgotten() {
    let mut heads = HeadsSeen::default();
    for n in 0..MAX_HEADS as u64 + 1 {
        heads.see("o/r", n, "h", 1_000 + n as i64);
    }
    assert_eq!(heads.see("o/r", 0, "h", 9_999_999), 9_999_999);
    assert_eq!(heads.see("o/r", 5, "h", 9_999_999), 1_005);
}

#[test]
fn an_unreadable_heads_file_counts_every_head_from_now() {
    let dir = tempfile::tempdir().unwrap();
    for bad in [&b"{not json"[..], b"", b"[{\"repo\": 1}]", b"\xff\xfe"] {
        fs::write(dir.path().join("heads.json"), bad).unwrap();
        let mut heads = HeadsSeen::load(dir.path());
        assert_eq!(heads.see("o/r", 1, "h1", 700), 700);
    }
    fs::remove_file(dir.path().join("heads.json")).unwrap();
    fs::create_dir(dir.path().join("heads.json")).unwrap();
    let mut heads = HeadsSeen::load(dir.path());
    assert_eq!(heads.see("o/r", 1, "h1", 700), 700);
}
