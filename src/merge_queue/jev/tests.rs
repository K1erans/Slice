use super::*;
use slice_core::rules::jev::chunks;
use std::os::unix::fs::PermissionsExt;

fn head() -> HeadKey {
    (42, "abc1234".into(), "b45e".into())
}

#[test]
fn each_statement_reads_as_the_step_shows_it() {
    let mut jev = Personal::default();
    let h = head();
    let s = "makes network calls";
    assert_eq!(
        jev.state(&h, s, false),
        JevState::Unavailable(NO_KEY.into())
    );
    assert_eq!(jev.state(&h, s, true), JevState::Pending, "not read yet");
    assert!(jev.needs(&h, &[s.into()]));
    let chunk = chunks("net.rs", "send();", &[(1, 1)]);
    jev.heads.entry(h.clone()).or_default().chunks = Some(Ok(chunk.clone()));
    assert_eq!(jev.state(&h, s, true), JevState::Pending, "not scored yet");
    lock(&jev.scores).insert(cache_key(s, &chunk[0].text, MODEL), 0.25);
    assert_eq!(
        jev.state(&h, s, true),
        JevState::Scored(vec![ChunkScore {
            chunk: "net.rs:1-1".into(),
            score: 0.25
        }])
    );
    assert!(!jev.needs(&h, &[s.into()]));
    assert!(
        jev.needs(&h, &[s.into(), "logs secrets".into()]),
        "another statement isn't scored"
    );
    // No chunks at all: scored on nothing, which core blocks.
    let empty = (43, "def".into(), "b45e".into());
    jev.heads.entry(empty.clone()).or_default().chunks = Some(Ok(vec![]));
    assert_eq!(jev.state(&empty, s, true), JevState::Scored(vec![]));
    // A failure waits for a Re-run.
    jev.heads.get_mut(&h).unwrap().failed = Some("Jev answered HTTP 429".into());
    assert_eq!(
        jev.state(&h, s, true),
        JevState::Unavailable(
            "Jev couldn't score it. Jev answered HTTP 429. Re-run to try again.".into()
        )
    );
    assert!(!jev.needs(&h, &[s.into()]));
    jev.rerun(h.clone());
    assert!(jev.has_again());
    assert!(jev.heads[&h].failed.is_none());
    // Unreadable: the label.
    jev.unreadable(h.clone(), "logo.png".into());
    assert_eq!(
        jev.state(&h, s, true),
        JevState::Unreadable("logo.png".into())
    );
    // A refused key says so everywhere, and only a queue read or a Re-run looks for another.
    jev.refused = Some("print".into());
    assert_eq!(
        jev.state(&h, s, true),
        JevState::Unavailable(crate::jev::REFUSED.into())
    );
    assert!(!jev.may_start(false));
    assert!(jev.may_start(true));
    // Heads no pull request is at are forgotten.
    jev.only(&HashSet::from([empty.clone()]));
    assert!(jev.heads.contains_key(&empty) && !jev.heads.contains_key(&h));
}

type Read = crate::github::Result<Option<String>>;

/// A judged file adding its line 1 at `path` and, with `old`, only removing line 1 of that path at the merge base.
fn judged(path: &str, old: Option<&str>) -> Judged {
    Judged {
        path: path.into(),
        old_path: old.unwrap_or(path).into(),
        added: vec![(1, 1)],
        removed: old.map(|_| (1, 1)).into_iter().collect(),
    }
}

/// `n` files named f0, f1, ….
fn many(n: usize) -> Vec<Judged> {
    (0..n).map(|i| judged(&format!("f{i}"), None)).collect()
}

fn pause(ms: u64) {
    std::thread::sleep(std::time::Duration::from_millis(ms));
}

#[test]
fn at_most_four_files_are_read_at_once() {
    let (now, peak) = (AtomicUsize::new(0), AtomicUsize::new(0));
    let read = read_files(&many(12), "h", "b", |path, _| {
        peak.fetch_max(now.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
        pause(30);
        now.fetch_sub(1, Ordering::SeqCst);
        Ok(Some(path.to_owned()))
    });
    assert_eq!(read.unwrap().unwrap().len(), 12);
    let peak = peak.into_inner();
    assert!((2..=4).contains(&peak), "{peak} at once");
}

/// Added and removed lines, a rename, two copies of one file and a path listed twice; every read answers, fails, is
/// missing or is too long for Jev in turn, and earlier files answer later.
#[test]
fn files_read_together_give_what_reading_them_in_turn_gives() {
    let files = [
        judged("a", Some("a")),
        judged("new", Some("old")),
        judged("copy1", Some("source")),
        judged("copy2", Some("source")),
        judged("twice", None),
        judged("twice", None),
        judged("z", Some("z")),
    ];
    let good = |path: &str, at: &str| -> Read { Ok(Some(format!("{path} at {at}\n"))) };
    let mut reads = Vec::new();
    let all = read_chunks(&files, "h", "b", |path, at| {
        reads.push((path.to_owned(), at.to_owned()));
        good(path, at)
    });
    assert_eq!(
        (reads.len(), all.as_ref().unwrap().as_ref().unwrap().len()),
        (12, 12)
    );
    let slow = |path: &str| pause(if matches!(path, "a" | "new") { 5 } else { 0 });
    let together = read_files(&files, "h", "b", |path, at| {
        slow(path);
        good(path, at)
    });
    assert_eq!(together, all);
    let bad: [Read; 3] = [
        Err("HTTP 502".into()),
        Ok(None),
        Ok(Some("x".repeat(slice_core::rules::jev::MAX_CODE + 1))),
    ];
    for bad in &bad {
        for (bad_path, bad_at) in &reads {
            let text = |path: &str, at: &str| {
                if (path, at) == (bad_path.as_str(), bad_at.as_str()) {
                    bad.clone()
                } else {
                    good(path, at)
                }
            };
            let in_turn = read_chunks(&files, "h", "b", text);
            assert!(!matches!(in_turn, Ok(Ok(_))));
            let together = read_files(&files, "h", "b", |path, at| {
                slow(path);
                text(path, at)
            });
            assert_eq!(together, in_turn, "{bad_path} at {bad_at}");
        }
    }
}

#[test]
fn the_first_file_that_cant_be_read_is_the_one_shown() {
    // f1 and f3 both fail, f3 first.
    let both = |f1: Read| {
        read_files(&many(5), "h", "b", move |path, _| match path {
            "f1" => {
                pause(50);
                f1.clone()
            }
            "f3" => Err("f3 failed".into()),
            _ => Ok(Some("x".into())),
        })
    };
    assert_eq!(both(Err("f1 failed".into())), Err("f1 failed".into()));
    // A missing file before a failed one: Jev can't read it.
    assert_eq!(both(Ok(None)), Ok(Err("f1".into())));
}

/// A path listed twice whose reads differ: the one that fails still stops it, although the other answers last.
#[test]
fn a_path_listed_twice_that_fails_once_isnt_scored() {
    let mut files = many(20);
    files[1] = files[0].clone();
    let twice = AtomicUsize::new(0);
    let read = read_files(&files, "h", "b", |path, _| {
        if path == "f0" && twice.fetch_add(1, Ordering::SeqCst) == 1 {
            return Err("HTTP 502".into());
        }
        pause(30);
        Ok(Some("x".into()))
    });
    assert_eq!(read, Err("HTTP 502".into()));
}

/// Every file but the first fails, so each worker reads one that fails and takes no other, whichever is faster.
#[test]
fn an_early_failure_stops_the_other_reads() {
    let reads = AtomicUsize::new(0);
    let read = read_files(&many(20), "h", "b", |path, _| {
        reads.fetch_add(1, Ordering::SeqCst);
        if path != "f0" {
            return Err("HTTP 403".into());
        }
        Ok(Some("x".into()))
    });
    assert_eq!(read, Err("HTTP 403".into()));
    let reads = reads.into_inner();
    assert!(reads <= 5, "{reads} reads");
}

impl Personal {
    /// Replaces what is known with a running job on the same heads whose third file read panics.
    pub(crate) fn job_that_panics(&mut self) {
        let heads = std::mem::take(&mut self.heads).into_keys().collect();
        self.job = Some(Job {
            heads,
            stale: false,
            forced: HashSet::new(),
            handle: std::thread::spawn(|| {
                let _ = read_files(&many(5), "h", "b", |path, _| {
                    assert_ne!(path, "f2");
                    Ok(Some("x".into()))
                });
                Done::default()
            }),
        });
    }
}

#[test]
fn scores_survive_a_restart_in_a_private_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(SCORES_FILE);
    assert_eq!(Scores::load(&path).get("a"), None, "no file: no scores");
    let mut scores = Scores::default();
    scores.insert("a".into(), 0.5);
    scores.insert("b".into(), 1.0);
    scores.insert("a".into(), 0.75);
    scores.save(&path).unwrap();
    let mode = std::fs::metadata(&path).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    let back = Scores::load(&path);
    assert_eq!((back.get("a"), back.get("b")), (Some(0.75), Some(1.0)));
    // A broken file, or scores out of range, are skipped.
    std::fs::write(&path, "not json").unwrap();
    assert_eq!(Scores::load(&path).get("a"), None);
    std::fs::write(&path, r#"[["a", 1.5], ["b", -0.1], ["c", 0.0]]"#).unwrap();
    let back = Scores::load(&path);
    assert_eq!(
        (back.get("a"), back.get("b"), back.get("c")),
        (None, None, Some(0.0))
    );
}

#[test]
fn the_oldest_scores_go_past_the_limit() {
    let mut scores = Scores::default();
    let limit = slice_core::rules::jev::MAX_CACHE_ENTRIES;
    for i in 0..=limit {
        scores.insert(i.to_string(), 0.5);
    }
    assert_eq!(scores.get("0"), None);
    assert_eq!(scores.get("1"), Some(0.5));
    assert_eq!(scores.get(&limit.to_string()), Some(0.5));
}

/// `jev` with a finished job for `h` that learned `done`; `stale`: `jev.skip` changed while it ran.
fn finish(jev: &mut Personal, h: &HeadKey, done: Done, stale: bool) {
    jev.job = Some(Job {
        heads: HashSet::from([h.clone()]),
        stale: false,
        forced: HashSet::from([h.clone()]),
        handle: std::thread::spawn(|| done),
    });
    if stale {
        jev.skip_changed();
    }
    while !jev.land() {
        std::thread::yield_now();
    }
}

#[test]
fn a_re_run_keeps_only_what_attempts_since_the_last_finished_run_got() {
    let h = head();
    let a = HashSet::from(["a".to_owned()]);
    let partway = || Done {
        chunks: vec![(h.clone(), Ok(vec![]))],
        failed: vec![(h.clone(), "Jev answered HTTP 429".into())],
        got: vec![(h.clone(), a.clone())],
        ..Done::default()
    };
    let mut jev = Personal::default();
    finish(&mut jev, &h, partway(), false);
    jev.rerun(h.clone());
    assert_eq!(jev.got(&h), a);
    // GitHub wouldn't give the files, or a refused key stopped the job before this head: nothing is forgotten.
    let unread = Done {
        failed: vec![(h.clone(), "GitHub is down".into())],
        ..Done::default()
    };
    finish(&mut jev, &h, unread, false);
    assert_eq!(jev.got(&h), a);
    // A run that finished: the next Re-run keeps nothing.
    let finished = Done {
        chunks: vec![(h.clone(), Ok(vec![]))],
        ..Done::default()
    };
    finish(&mut jev, &h, finished, false);
    assert!(jev.got(&h).is_empty());
    // `jev.skip` changed while the job ran: its failure is dropped, and what it got with it.
    finish(&mut jev, &h, partway(), true);
    assert!(jev.got(&h).is_empty());
    assert!(jev.needs(&h, &[]), "the head is read again");
}

/// Saves one score as a job of its own would.
fn save_one(path: &Path, id: &str, score: f64) {
    let mut scores = Scores::default();
    scores.buy(id.into(), score);
    save_bought(path, &Mutex::new(scores)).unwrap();
}

#[test]
fn a_leftover_job_keeps_what_another_saved() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(SCORES_FILE);
    save_one(&path, "a", 0.2);
    std::thread::scope(|scope| {
        for i in 0..8 {
            let path = &path;
            scope.spawn(move || save_one(path, &format!("job {i}"), 0.5));
        }
    });
    save_one(&path, "a", 0.9);
    let back = Scores::load(&path);
    assert_eq!(back.get("a"), Some(0.9));
    assert!((0..8).all(|i| back.get(&format!("job {i}")) == Some(0.5)));
}

/// A scores file that can't be read is left as it is: replacing it would drop what it holds.
#[cfg(unix)]
#[test]
fn a_file_that_cant_be_read_isnt_replaced() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(SCORES_FILE);
    save_one(&path, "first", 0.2);
    let mode = |m| std::fs::set_permissions(&path, std::fs::Permissions::from_mode(m)).unwrap();
    mode(0o000);
    if std::fs::read(&path).is_ok() {
        return; // Root reads anything.
    }
    let scores = Mutex::new(Scores::default());
    lock(&scores).buy("second".into(), 0.9);
    assert!(save_bought(&path, &scores).is_err());
    mode(0o600);
    save_bought(&path, &scores).unwrap();
    let back = Scores::load(&path);
    assert_eq!((back.get("first"), back.get("second")), (Some(0.2), Some(0.9)));
}

/// A save that fails loses nothing: the next one writes its scores too, beside what another job saved meanwhile.
#[test]
fn a_failed_save_goes_with_the_next_one() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(SCORES_FILE);
    let scores = Mutex::new(Scores::default());
    lock(&scores).buy("first".into(), 0.2);
    // A folder in the file's place stops the save.
    std::fs::create_dir(&path).unwrap();
    assert!(save_bought(&path, &scores).is_err());
    std::fs::remove_dir(&path).unwrap();
    save_one(&path, "other job", 0.5);

    lock(&scores).buy("second".into(), 0.9);
    save_bought(&path, &scores).unwrap();
    let back = Scores::load(&path);
    assert_eq!(
        ["first", "other job", "second"].map(|id| back.get(id)),
        [Some(0.2), Some(0.5), Some(0.9)]
    );
    assert!(lock(&scores).unsaved.is_empty(), "written once");
}
