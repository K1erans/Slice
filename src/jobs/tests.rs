use super::*;
use crate::guide::DoorKind;
use crate::local::Location;
use slice_core::harness::Harness;
use std::path::PathBuf;

fn pr(number: u32, head: &str) -> Revision {
    Revision::PullRequest {
        number,
        head: head.into(),
    }
}

fn record(
    revision: Revision,
    status: JobStatus,
    key: &str,
    result: Option<serde_json::Value>,
) -> JobRecord {
    JobRecord {
        revision,
        kind: JobKind::Guide,
        trigger: Trigger::Manual,
        status,
        started: 100,
        finished: Some(160),
        key: key.into(),
        change_key: String::new(),
        result,
    }
}

fn guide_json(title: &str) -> serde_json::Value {
    serde_json::to_value(crate::mock_guide::pr_1482_guide())
        .map(|mut v| {
            v["title"] = title.into();
            v
        })
        .unwrap()
}

fn files(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[test]
fn open_is_none_without_a_config_folder() {
    // Under cfg(test) there is no config folder outside the inbox fixture.
    assert!(Store::open(&Location::Local(PathBuf::from("/repo"))).is_none());
}

#[test]
fn folder_per_repository_location() {
    let a = folder(Path::new("/c"), &Location::Local(PathBuf::from("/repo")));
    let b = folder(Path::new("/c"), &Location::Local(PathBuf::from("/other")));
    assert_ne!(a, b);
    assert!(a.starts_with("/c/jobs"));
    assert_eq!(
        a,
        folder(Path::new("/c"), &Location::Local(PathBuf::from("/repo")))
    );
}

#[test]
fn round_trip_every_revision_kind() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(dir.path().join("jobs"));
    for revision in [
        pr(7, "abc"),
        Revision::Branch {
            name: "feature/x".into(),
            head: "def".into(),
        },
        Revision::LocalChanges { hash: "123".into() },
    ] {
        assert!(store.get(&revision, JobKind::Guide).is_none());
        let r = JobRecord {
            status: JobStatus::Failed("Codex is signed out.".into()),
            finished: None,
            ..record(revision.clone(), JobStatus::Running, "k", None)
        };
        store.put(&r).unwrap();
        let back = store.get(&revision, JobKind::Guide).unwrap();
        assert_eq!(back.revision, revision);
        assert_eq!(
            back.status,
            JobStatus::Failed("Codex is signed out.".into())
        );
        assert_eq!(
            (back.started, back.finished, back.key.as_str()),
            (100, None, "k")
        );
    }
    assert_eq!(files(&dir.path().join("jobs")).len(), 3);
}

#[test]
fn put_replaces_the_same_revision_and_kind() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(dir.path().to_path_buf());
    store
        .put(&record(pr(7, "abc"), JobStatus::Running, "k", None))
        .unwrap();
    store
        .put(&record(
            pr(7, "abc"),
            JobStatus::Done,
            "k",
            Some(guide_json("G")),
        ))
        .unwrap();
    assert_eq!(
        store.get(&pr(7, "abc"), JobKind::Guide).unwrap().status,
        JobStatus::Done
    );
    assert_eq!(
        files(dir.path()).len(),
        1,
        "one file, no temp left: {:?}",
        files(dir.path())
    );
    // Another head is another revision.
    assert!(store.get(&pr(7, "abd"), JobKind::Guide).is_none());
}

#[test]
fn files_are_private() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(dir.path().to_path_buf());
    store
        .put(&record(pr(1, "a"), JobStatus::Running, "k", None))
        .unwrap();
    store.set_doors(1, "a", None, &[]).unwrap();
    for name in files(dir.path()) {
        let mode = fs::metadata(dir.path().join(&name))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "{name}");
    }
}

#[test]
fn cached_guide_needs_done_and_the_same_key() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(dir.path().to_path_buf());
    let rev = pr(7, "abc");
    assert!(store.cached_guide(&rev, "k1").is_none());
    store
        .put(&record(rev.clone(), JobStatus::Running, "k1", None))
        .unwrap();
    assert!(
        store.cached_guide(&rev, "k1").is_none(),
        "running is not cached"
    );
    store
        .put(&record(
            rev.clone(),
            JobStatus::Done,
            "k1",
            Some(guide_json("Cached")),
        ))
        .unwrap();
    assert_eq!(store.cached_guide(&rev, "k1").unwrap().title, "Cached");
    assert!(
        store.cached_guide(&rev, "k2").is_none(),
        "another key misses"
    );
    assert!(
        store.cached_guide(&pr(7, "other"), "k1").is_none(),
        "another head misses"
    );
    store
        .put(&record(
            rev.clone(),
            JobStatus::Cancelled,
            "k1",
            Some(guide_json("Cached")),
        ))
        .unwrap();
    assert!(
        store.cached_guide(&rev, "k1").is_none(),
        "cancelled is not cached"
    );
    store
        .put(&record(
            rev.clone(),
            JobStatus::Done,
            "k1",
            Some(serde_json::json!({"not": "a guide"})),
        ))
        .unwrap();
    assert!(
        store.cached_guide(&rev, "k1").is_none(),
        "a result that isn't a guide misses"
    );
    store
        .put(&record(rev.clone(), JobStatus::Done, "k1", None))
        .unwrap();
    assert!(store.cached_guide(&rev, "k1").is_none());
}

#[test]
fn cached_change_needs_done_and_the_same_change_key() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(dir.path().to_path_buf());
    let rev = pr(7, "abc");
    let put = |status: JobStatus, change_key: &str| {
        let done = record(rev.clone(), status, "k1", Some(guide_json("Cached")));
        store
            .put(&JobRecord {
                change_key: change_key.into(),
                ..done
            })
            .unwrap();
    };
    put(JobStatus::Done, "c1");
    let (guide, key) = store.cached_change(&rev, "c1").unwrap();
    assert_eq!((guide.title.as_str(), key.as_str()), ("Cached", "k1"));
    assert!(store.cached_change(&rev, "c2").is_none());
    assert!(store.cached_change(&pr(7, "other"), "c1").is_none());
    put(JobStatus::Cancelled, "c1");
    assert!(store.cached_change(&rev, "c1").is_none());
    // Local changes, branches and older records have none: they never match each other.
    put(JobStatus::Done, "");
    assert!(store.cached_change(&rev, "").is_none());
}

#[test]
fn doors_declared_or_not_and_missing() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(dir.path().to_path_buf());
    assert_eq!(store.declared_door(3, "h"), None);
    assert_eq!(store.assessed_doors(3, "h"), None);
    store
        .set_doors(3, "h", None, &[Some(DoorKind::OneWay), None])
        .unwrap();
    assert_eq!(
        store.declared_door(3, "h"),
        Some(None),
        "not declared is Some(None)"
    );
    assert_eq!(
        store.assessed_doors(3, "h"),
        Some(vec![Some(DoorKind::OneWay), None])
    );
    store
        .set_doors(3, "h", Some(DoorKind::TwoWay), &[])
        .unwrap();
    assert_eq!(store.declared_door(3, "h"), Some(Some(DoorKind::TwoWay)));
    assert_eq!(store.assessed_doors(3, "h"), Some(vec![]));
    assert_eq!(store.declared_door(3, "h2"), None, "per head");
    assert_eq!(store.declared_door(4, "h"), None, "per number");
    // Doors and the guide record don't overwrite each other.
    store
        .put(&record(pr(3, "h"), JobStatus::Running, "k", None))
        .unwrap();
    assert_eq!(store.declared_door(3, "h"), Some(Some(DoorKind::TwoWay)));
    assert!(store.get(&pr(3, "h"), JobKind::Guide).is_some());
}

#[test]
fn an_unreadable_file_is_set_aside() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(dir.path().to_path_buf());
    store
        .put(&record(pr(7, "abc"), JobStatus::Done, "k", None))
        .unwrap();
    store.set_doors(7, "abc", None, &[]).unwrap();
    for name in files(dir.path()) {
        fs::write(dir.path().join(name), b"{ not json").unwrap();
    }
    assert!(store.get(&pr(7, "abc"), JobKind::Guide).is_none());
    assert!(store.cached_guide(&pr(7, "abc"), "k").is_none());
    assert_eq!(store.declared_door(7, "abc"), None);
    let names = files(dir.path());
    assert_eq!(names.len(), 2);
    assert!(names.iter().all(|n| n.ends_with(".json.bad")), "{names:?}");
    // A new put starts clean.
    store
        .put(&record(pr(7, "abc"), JobStatus::Running, "k", None))
        .unwrap();
    assert_eq!(
        store.get(&pr(7, "abc"), JobKind::Guide).unwrap().status,
        JobStatus::Running
    );
}

#[test]
fn empty_file_is_set_aside() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(dir.path().to_path_buf());
    store
        .put(&record(pr(1, "a"), JobStatus::Running, "k", None))
        .unwrap();
    let name = files(dir.path()).pop().unwrap();
    fs::write(dir.path().join(&name), b"").unwrap();
    assert!(store.get(&pr(1, "a"), JobKind::Guide).is_none());
    assert_eq!(files(dir.path()), vec![format!("{name}.bad")]);
}

#[test]
fn concurrent_puts_of_two_revisions_both_land() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(dir.path().to_path_buf());
    std::thread::scope(|s| {
        for head in ["one", "two"] {
            let store = &store;
            s.spawn(move || {
                for i in 0..50 {
                    store
                        .put(&record(
                            pr(9, head),
                            JobStatus::Running,
                            &format!("{head}{i}"),
                            None,
                        ))
                        .unwrap();
                }
            });
        }
    });
    assert_eq!(
        store.get(&pr(9, "one"), JobKind::Guide).unwrap().key,
        "one49"
    );
    assert_eq!(
        store.get(&pr(9, "two"), JobKind::Guide).unwrap().key,
        "two49"
    );
    assert_eq!(files(dir.path()).len(), 2, "no temp files left");
}

#[test]
fn concurrent_puts_of_one_revision_never_tear() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(dir.path().to_path_buf());
    std::thread::scope(|s| {
        for t in 0..4 {
            let store = &store;
            s.spawn(move || {
                for i in 0..25 {
                    store
                        .put(&record(
                            pr(9, "h"),
                            JobStatus::Running,
                            &format!("{t}-{i}"),
                            None,
                        ))
                        .unwrap();
                }
            });
        }
    });
    assert!(
        store
            .get(&pr(9, "h"), JobKind::Guide)
            .unwrap()
            .key
            .ends_with("-24")
    );
    assert_eq!(files(dir.path()).len(), 1);
}

#[test]
fn cache_key_covers_every_input() {
    let base = cache_key(Harness::Codex, Some("gpt-5"), Some("high"), "prompt", 1);
    assert_eq!(base.len(), 64);
    assert!(base.chars().all(|c| c.is_ascii_hexdigit()));
    assert_eq!(
        base,
        cache_key(Harness::Codex, Some("gpt-5"), Some("high"), "prompt", 1),
        "stable"
    );
    let others = [
        cache_key(Harness::Claude, Some("gpt-5"), Some("high"), "prompt", 1),
        cache_key(Harness::Codex, None, Some("high"), "prompt", 1),
        cache_key(Harness::Codex, Some("gpt-5"), None, "prompt", 1),
        cache_key(Harness::Codex, Some("gpt-5"), Some("high"), "prompt ", 1),
        cache_key(Harness::Codex, Some("gpt-5"), Some("high"), "prompt", 2),
        // Fields can't run into each other.
        cache_key(Harness::Codex, Some("gpt-5high"), None, "prompt", 1),
        cache_key(Harness::Codex, Some("gpt-5"), Some("highprompt"), "", 1),
    ];
    for k in others {
        assert_ne!(k, base);
    }
}

#[test]
fn latest_is_the_last_done_round_of_a_target_at_any_revision() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(dir.path().to_path_buf());
    let review = |revision: Revision, status: JobStatus, key: &str| JobRecord {
        kind: JobKind::Review,
        ..record(revision, status, key, Some(serde_json::json!(key)))
    };
    assert!(store.latest(&pr(7, "a"), JobKind::Review).is_none());
    store
        .put_latest(&review(pr(7, "a"), JobStatus::Done, "first"))
        .unwrap();
    // Another revision of the same PR sees it; another PR, branch or kind doesn't.
    assert_eq!(
        store.latest(&pr(7, "b"), JobKind::Review).unwrap().key,
        "first"
    );
    assert!(store.latest(&pr(8, "a"), JobKind::Review).is_none());
    assert!(store.latest(&pr(7, "a"), JobKind::Custom).is_none());
    let branch = |name: &str, head: &str| Revision::Branch {
        name: name.into(),
        head: head.into(),
    };
    assert!(store.latest(&branch("7", "a"), JobKind::Review).is_none());

    // A running or failed round is recorded under its revision but doesn't replace the latest.
    store
        .put_latest(&review(pr(7, "b"), JobStatus::Running, "second"))
        .unwrap();
    store
        .put_latest(&review(pr(7, "b"), JobStatus::Failed("x".into()), "second"))
        .unwrap();
    assert_eq!(
        store.latest(&pr(7, "b"), JobKind::Review).unwrap().key,
        "first"
    );
    assert_eq!(
        store.get(&pr(7, "b"), JobKind::Review).unwrap().key,
        "second"
    );
    store
        .put_latest(&review(pr(7, "b"), JobStatus::Done, "second"))
        .unwrap();
    assert_eq!(
        store.latest(&pr(7, "a"), JobKind::Review).unwrap().key,
        "second"
    );

    // Local changes are one target, whatever their hash.
    let local = |hash: &str| Revision::LocalChanges { hash: hash.into() };
    store
        .put_latest(&review(local("x"), JobStatus::Done, "local"))
        .unwrap();
    assert_eq!(
        store.latest(&local("y"), JobKind::Review).unwrap().key,
        "local"
    );

    // An unreadable latest is a miss, set aside as `.bad`.
    for name in files(dir.path()) {
        let path = dir.path().join(&name);
        if fs::read(&path).is_ok_and(|b| String::from_utf8_lossy(&b).contains("\"local\"")) {
            fs::write(&path, "{").unwrap();
        }
    }
    assert!(store.latest(&local("y"), JobKind::Review).is_none());
    assert!(files(dir.path()).iter().any(|n| n.ends_with(".bad")));
}
