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
    for i in 0..=MAX_SCORES {
        scores.insert(i.to_string(), 0.5);
    }
    assert_eq!(scores.get("0"), None);
    assert_eq!(scores.get("1"), Some(0.5));
    assert_eq!(scores.get(&MAX_SCORES.to_string()), Some(0.5));
}
