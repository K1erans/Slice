//! Review memory on disk ([`crate::guide::memory::Memory`]). It lives in the same reviews
//! folder and the same record as a pull request's viewed marks and drafts
//! ([`super::progress`]); local changes and branches get records of their own there, keyed
//! by repository, branch and what was diffed.
// The review lifecycle calls these; until it is wired, only the tests do.
#![allow(dead_code)]
use super::progress::{self, Record};
use crate::github::Repo;
use crate::guide::memory::Memory;
use crate::local::Location;
use crate::state::State;
use crate::theme::store::config_dir;
use std::{
    fs, io,
    path::{Path, PathBuf},
};

/// Whose memory: stable across runs and new revisions.
#[derive(Clone, Debug)]
pub(crate) enum MemoryKey {
    PullRequest {
        repo: Repo,
        number: u32,
    },
    /// The branch keeps unrelated work in one checkout apart; `branch_review` is the
    /// branch's whole change rather than its uncommitted one.
    Local {
        location: Location,
        branch: String,
        branch_review: bool,
    },
}

impl MemoryKey {
    fn file(&self, dir: &Path) -> PathBuf {
        match self {
            Self::PullRequest { repo, number } => progress::pr_file(dir, repo, *number),
            Self::Local {
                location,
                branch,
                branch_review,
            } => {
                let place = serde_json::to_string(location).unwrap_or_default();
                let what = if *branch_review { "branch" } else { "changes" };
                let key = format!("local\0{place}\0{branch}\0{what}");
                dir.join(format!("{}.json", blake3::hash(key.as_bytes())))
            }
        }
    }
}

/// The reviews folder; `None` under test outside the inbox fixture.
pub(crate) fn reviews_dir() -> Option<PathBuf> {
    config_dir().map(|d| d.join("reviews"))
}

/// The memory saved for `key` in the reviews folder `dir`; empty when there is none. A record
/// that doesn't parse is moved aside to `<name>.json.bad`, so the next load starts empty and
/// the next save works; one that can't be read (permissions, IO) stays where it is. Either
/// way the error is a sentence for the reviewer.
pub(crate) fn load_memory(dir: &Path, key: &MemoryKey) -> Result<Memory, String> {
    let path = key.file(dir);
    progress::read(&path).map(|r| r.memory).map_err(|e| {
        let unparsable = e
            .get_ref()
            .is_some_and(|inner| inner.is::<serde_json::Error>());
        if unparsable {
            let _ = fs::rename(&path, path.with_extension("json.bad"));
        }
        format!("Could not restore review. {e}")
    })
}

/// Save `memory` into `key`'s record, keeping every other field of it. A record that can't
/// be read is not overwritten: the error says so.
pub(crate) fn save_memory(dir: &Path, key: &MemoryKey, memory: &Memory) -> io::Result<()> {
    let path = key.file(dir);
    let mut record = progress::read(&path)?;
    record.memory = memory.clone();
    progress::write(&path, &record)
}

/// A connected pull request's memory, in its loaded record (one writer per file: the
/// record is written whole by [`progress::save`]).
pub(crate) fn pr_memory(s: &State, n: u32) -> Option<&Memory> {
    s.prs_ui.records.get(&n).map(|r: &Record| &r.memory)
}

/// Replace a connected pull request's memory and write its record, when it is loaded.
pub(crate) fn set_pr_memory(s: &mut State, n: u32, memory: Memory) {
    let Some(record) = s.prs_ui.records.get_mut(&n) else {
        return;
    };
    if record.memory != memory {
        record.memory = memory;
        progress::save(s, n);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::guide::memory::{Round, SavedComments, SavedLine};
    use crate::guide::{
        CarryDecision, LineComment, PostedComment, PostedReview, ReviewAction, Severity, Side,
    };
    use crate::jobs::Revision;

    /// A fresh reviews folder, deleted on drop.
    struct Dir(PathBuf);
    impl Dir {
        fn new(name: &str) -> Self {
            let d =
                std::env::temp_dir().join(format!("slice-memory-{}-{name}", std::process::id()));
            let _ = fs::remove_dir_all(&d);
            fs::create_dir_all(&d).unwrap();
            Self(d)
        }
    }
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn repo() -> Repo {
        crate::github::Repo {
            location: Location::Local("/src/shop".into()),
            name: "Shop".into(),
            login: "Acme".into(),
            branch: "main".into(),
            commit: "abc".into(),
            base: "main".into(),
            methods: Vec::new(),
        }
    }

    fn local(branch: &str, branch_review: bool) -> MemoryKey {
        MemoryKey::Local {
            location: Location::Local("/src/shop".into()),
            branch: branch.into(),
            branch_review,
        }
    }

    fn memory() -> Memory {
        let comment = LineComment {
            id: 1,
            file: "a.rs".into(),
            side: Side::Additions,
            start: 2,
            end: 3,
            text: "Check it".into(),
            severity: Severity::Blocking,
            from_last_round: true,
        };
        let comments = SavedComments {
            lines: vec![SavedLine {
                comment,
                anchor: Default::default(),
            }],
            ..Default::default()
        };
        let rev = Revision::Branch {
            name: "feat".into(),
            head: "f00".into(),
        };
        Memory {
            revision: Some(rev.clone()),
            stop: Some(1),
            posted: vec![PostedReview {
                at: 3.5,
                unix: 1_700_000_000,
                action: ReviewAction::RequestChanges,
                comments: vec![PostedComment {
                    id: 1,
                    kind: crate::guide::CommentKind::Line,
                    text: "Check it".into(),
                    severity: Severity::Blocking,
                    update: false,
                    github: Some("PRRC_kwDOA1".into()),
                }],
            }],
            last_round: Some(Round {
                revision: rev,
                at: 1_700_000_000,
                action: None,
                comments: comments.clone(),
            }),
            comments,
            decisions: [(1, CarryDecision::Kept)].into(),
            ..Default::default()
        }
    }

    /// A record exactly as Slice wrote it before review memory (ee4428b): viewed marks, a
    /// reader's note and a guide's, text drafts and the guide mirror.
    const BEFORE_MEMORY: &str = r#"{"viewed":{"src/a.rs":"5f0c1b8e2d"},"notes":[{"line":{"body":"Mine","path":"src/a.rs","left":false,"start":3,"end":4},"fingerprint":"5f0c1b8e2d","excerpt":"let a = 1;\nlet b = 2;"},{"line":{"body":"**Should fix:** Guide's","path":"src/b.rs","left":true,"start":7,"end":7},"fingerprint":"77aa","guide":12}],"drafts":{"summary":"Looks close","verdict":"request_changes","line":{"text":"Rename","suggestion":"let total = 0;","at":{"path":"src/a.rs","left":false,"start":3,"end":3,"excerpt":"let a = 1;"}},"comment":"General","replies":{"PRRT_1":"Because"}},"guide":{"lines":[[12,{"body":"**Should fix:** Guide's","path":"src/b.rs","left":true,"start":7,"end":7}]],"body":"<!-- slice-guide -->\n- one"}}"#;

    fn json(path: &Path) -> serde_json::Value {
        serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
    }

    #[test]
    fn a_record_from_before_memory_loads_and_round_trips_with_nothing_lost() {
        let dir = Dir::new("before");
        let key = MemoryKey::PullRequest {
            repo: repo(),
            number: 7,
        };
        let path = key.file(&dir.0);
        fs::write(&path, BEFORE_MEMORY).unwrap();
        assert!(load_memory(&dir.0, &key).unwrap().is_empty());
        // Saving no memory rewrites it as it was.
        save_memory(&dir.0, &key, &Memory::default()).unwrap();
        assert_eq!(
            json(&path),
            serde_json::from_str::<serde_json::Value>(BEFORE_MEMORY).unwrap()
        );
        // Saving memory adds it and keeps the rest.
        save_memory(&dir.0, &key, &memory()).unwrap();
        let mut saved = json(&path);
        assert!(saved.as_object_mut().unwrap().remove("memory").is_some());
        assert_eq!(
            saved,
            serde_json::from_str::<serde_json::Value>(BEFORE_MEMORY).unwrap()
        );
        assert_eq!(load_memory(&dir.0, &key).unwrap(), memory());
    }

    #[test]
    fn the_pull_request_key_is_the_file_progress_already_writes() {
        let dir = Dir::new("prkey");
        let key = MemoryKey::PullRequest {
            repo: repo(),
            number: 7,
        };
        let name = key.file(&dir.0);
        let lower = "github.com/acme/shop/7";
        assert_eq!(
            name,
            dir.0
                .join(format!("{}.json", blake3::hash(lower.as_bytes())))
        );
    }

    #[test]
    fn a_memory_round_trips_and_an_empty_one_deletes_its_file() {
        let dir = Dir::new("roundtrip");
        let key = local("feat", false);
        save_memory(&dir.0, &key, &memory()).unwrap();
        assert_eq!(load_memory(&dir.0, &key).unwrap(), memory());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(key.file(&dir.0)).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        save_memory(&dir.0, &key, &Memory::default()).unwrap();
        assert!(
            !key.file(&dir.0).exists(),
            "nothing left to remember: no file"
        );
        assert!(load_memory(&dir.0, &key).unwrap().is_empty());
    }

    #[test]
    fn local_keys_keep_branches_and_kinds_apart() {
        let dir = Dir::new("keys");
        save_memory(&dir.0, &local("feat", false), &memory()).unwrap();
        assert!(
            load_memory(&dir.0, &local("feat", true))
                .unwrap()
                .is_empty()
        );
        assert!(
            load_memory(&dir.0, &local("other", false))
                .unwrap()
                .is_empty()
        );
        let remote = MemoryKey::Local {
            location: Location::Remote {
                host: crate::remote::Host::parse("box").unwrap(),
                path: "/src/shop".into(),
            },
            branch: "feat".into(),
            branch_review: false,
        };
        assert!(
            load_memory(&dir.0, &remote).unwrap().is_empty(),
            "the same path on another machine is another repository"
        );
        assert_eq!(
            load_memory(&dir.0, &local("feat", false)).unwrap(),
            memory()
        );
    }

    #[test]
    fn a_record_with_a_future_field_loads_and_keeps_it() {
        let dir = Dir::new("future");
        let key = local("feat", true);
        let path = key.file(&dir.0);
        fs::write(
            &path,
            r#"{"viewed":{},"someday":{"x":[1,2]},"memory":{"stop":2,"later":true}}"#,
        )
        .unwrap();
        assert_eq!(load_memory(&dir.0, &key).unwrap().stop, Some(2));
        save_memory(&dir.0, &key, &Memory::default()).unwrap();
        assert_eq!(
            json(&path),
            serde_json::json!({"viewed":{},"notes":[],"someday":{"x":[1,2]}})
        );
    }

    #[test]
    fn unreadable_bytes_move_aside_and_the_next_save_works() {
        for (name, bytes) in [
            ("junk", &b"{ not json"[..]),
            ("binary", &[0xff, 0xfe, 0][..]),
            ("empty", &b""[..]),
            ("wrong", &br#"{"memory":{"stop":"x"}}"#[..]),
        ] {
            let dir = Dir::new(name);
            let key = local("feat", false);
            let path = key.file(&dir.0);
            fs::write(&path, bytes).unwrap();
            let err = load_memory(&dir.0, &key).unwrap_err();
            assert!(
                err.starts_with("Could not restore review."),
                "{name}: {err}"
            );
            assert_eq!(
                fs::read(path.with_extension("json.bad")).unwrap(),
                bytes,
                "{name}: kept aside as it was"
            );
            assert!(load_memory(&dir.0, &key).unwrap().is_empty());
            save_memory(&dir.0, &key, &memory()).unwrap();
            assert_eq!(load_memory(&dir.0, &key).unwrap(), memory());
        }
    }

    #[test]
    fn a_save_never_overwrites_a_record_it_cannot_read() {
        let dir = Dir::new("nooverwrite");
        let key = local("feat", false);
        let path = key.file(&dir.0);
        fs::write(&path, "{ not json").unwrap();
        assert!(save_memory(&dir.0, &key, &memory()).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "{ not json");
    }

    #[test]
    fn a_record_that_cannot_be_read_for_another_reason_stays_where_it_is() {
        let dir = Dir::new("ioerror");
        let key = local("feat", false);
        let path = key.file(&dir.0);
        // Reading a folder fails with an IO error, not a parse error.
        fs::create_dir_all(&path).unwrap();
        let err = load_memory(&dir.0, &key).unwrap_err();
        assert!(err.starts_with("Could not restore review."), "{err}");
        assert!(path.is_dir(), "left in place");
        assert!(!path.with_extension("json.bad").exists());
    }
}
