//! Reading what a guide job will be given, off the UI thread: the real patch at one revision,
//! the repository context, and the request the summary card shows.
use std::path::PathBuf;
use std::thread::{self, JoinHandle};

use slice_core::context::RepoContext;
use slice_core::harness::Harness;

use super::{Gathered, HERE, Owned, Runner};
use crate::guide::send::{self, Inputs, Outgoing, Subject};
use crate::guide::{ReviewTarget, TestsMode, doors, format};
use crate::jobs::{self, Revision, Store};
use crate::local::{Entry, Location, Target};
use crate::state::*;

struct Ask {
    target: ReviewTarget,
    location: Location,
    /// The checkout's state, for local changes and branches.
    snapshot: Option<Target>,
    /// The checkout root and branch the context is read for.
    root: PathBuf,
    branch: String,
    entries: Vec<Entry>,
    /// Branch: what the branch is compared with (label, reference), or its latest commit.
    comparison: Option<(String, String)>,
    tip: Option<Vec<FileDiff>>,
    pr: Option<(Owned, Vec<FileDiff>)>,
    read_plan: bool,
    instructions: String,
    tests: TestsMode,
    runner: Runner,
    store: Option<Store>,
}

/// A pull request's change at one head commit, as GitHub returned it: what a guide or a review
/// tool is given for it.
pub(crate) struct PrChange {
    pub number: u32,
    pub title: String,
    pub body: String,
    /// The head commit.
    pub head: String,
    pub base: String,
    /// The head branch, which the repository context is read for.
    pub branch: String,
    pub files: Vec<FileDiff>,
}

impl PrChange {
    pub(crate) fn of(pr: &PullRequest, head: String) -> PrChange {
        PrChange {
            number: pr.number,
            title: pr.title.clone(),
            body: pr.body.clone(),
            head,
            base: pr.base.clone(),
            branch: pr.head.clone(),
            files: pr.files.clone(),
        }
    }

    fn subject(self) -> (Owned, Vec<FileDiff>) {
        let declared = doors::declared(&self.body);
        let owned = Owned::PullRequest {
            number: self.number,
            title: self.title,
            body: self.body,
            head: self.head,
            base: self.base,
            declared,
        };
        (owned, self.files)
    }
}

/// Where the store is, in a form a worker thread can open.
#[derive(Clone)]
pub(super) enum StoreAt {
    /// Tests: the fake engine's folder.
    #[cfg(test)]
    Dir(PathBuf),
    Location(Location),
}

impl StoreAt {
    pub(super) fn open(&self) -> Option<Store> {
        match self {
            #[cfg(test)]
            Self::Dir(d) => Some(Store::at(d.clone())),
            Self::Location(l) => Store::open(l),
        }
    }
}

/// A change whose every file is left out of what a guide sends: no job starts, since its
/// guide could place nothing.
pub(crate) const ONLY_SKIPPED: &str = "There is nothing to guide: a guide leaves out lock files, bundles and generated files, and this change has nothing else.";

pub(super) fn begin_gathering(
    s: &State,
    target: &ReviewTarget,
    runner: &Runner,
    instructions: Option<&str>,
) -> Result<JoinHandle<Result<Gathered, String>>, String> {
    let location = super::location_of(s, target).ok_or("Open a repository to write a guide.")?;
    let snapshot = s.local.target.clone();
    let loading = || "The repository is still loading. Try again in a moment.".to_owned();
    let (comparison, tip, pr) = match target {
        ReviewTarget::LocalChanges => {
            snapshot.as_ref().ok_or_else(loading)?;
            (None, None, None)
        }
        ReviewTarget::Branch => {
            let snapshot = snapshot.as_ref().ok_or_else(loading)?;
            if snapshot.head.is_empty() {
                return Err("There are no commits on this branch yet.".into());
            }
            let comparison = super::super::checkout::comparison(s, snapshot);
            let tip = comparison.is_none().then(|| {
                s.commits
                    .first()
                    .map(|c| c.files.clone())
                    .unwrap_or_default()
            });
            (comparison, tip, None)
        }
        ReviewTarget::PullRequest(n) => {
            let live = s
                .github
                .live
                .as_ref()
                .ok_or("Connect the pull request inbox to write a guide for a pull request.")?;
            let p = live
                .prs
                .iter()
                .find(|p| p.number == *n)
                .ok_or("That pull request is no longer in the inbox.")?;
            let head = live
                .sha
                .clone()
                .filter(|_| live.selected == Some(*n))
                .ok_or("The pull request is still loading. Try again in a moment.")?;
            (None, None, Some(PrChange::of(p, head)))
        }
    };
    let store = super::store_at(s, target)
        .ok_or("Open a repository to write a guide.")?
        .open();
    // A pull request's context is read in the inbox's checkout, for the PR's head branch.
    let (root, branch) = match (&pr, &snapshot) {
        (Some(pr), _) => (location.path().to_owned(), pr.branch.clone()),
        (None, Some(t)) => (t.root.clone(), t.branch.clone()),
        (None, None) => return Err(loading()),
    };
    let ask = Ask {
        target: target.clone(),
        location,
        snapshot,
        root,
        branch,
        entries: s.local.entries.clone(),
        comparison,
        tip,
        pr: pr.map(PrChange::subject),
        read_plan: s.settings.guide.read_plan,
        instructions: instructions
            .map(str::to_owned)
            .unwrap_or_else(|| s.settings.guide.instructions.clone()),
        tests: s.settings.guide.tests,
        runner: runner.clone(),
        store,
    };
    Ok(thread::spawn(move || gather(ask)))
}

/// What a guide job on pull request `change` will be given, read on this thread: the change
/// as GitHub returned it, and the repository context of its head branch in `location`'s
/// checkout. No UI state: an automation reads a pull request this way.
pub(super) fn gather_pr(
    location: Location,
    change: PrChange,
    read_plan: bool,
    instructions: String,
    tests: TestsMode,
    runner: Runner,
    store: Option<Store>,
) -> Result<Gathered, String> {
    let target = ReviewTarget::PullRequest(change.number);
    let (root, branch) = (location.path().to_owned(), change.branch.clone());
    gather(Ask {
        target,
        location,
        snapshot: None,
        root,
        branch,
        entries: Vec::new(),
        comparison: None,
        tip: None,
        pr: Some(change.subject()),
        read_plan,
        instructions,
        tests,
        runner,
        store,
    })
}

/// The real patch at this revision, the repository context, and what will be sent.
fn gather(ask: Ask) -> Result<Gathered, String> {
    let backend = ask.location.backend();
    backend.connect()?;
    let (files, revision, subject) = match &ask.target {
        ReviewTarget::LocalChanges => {
            let snapshot = ask
                .snapshot
                .as_ref()
                .ok_or("The repository is still loading.")?;
            let mut files = backend.worktree_patch(snapshot)?;
            // `git diff HEAD` leaves out files Git doesn't track yet; the snapshot has them.
            for entry in &ask.entries {
                if files.iter().any(|f| f.path == entry.path) {
                    continue;
                }
                if let Some(file) = entry.unstaged.as_ref().or(entry.staged.as_ref()) {
                    files.push(file.clone());
                }
            }
            if files.is_empty() {
                return Err("There is nothing to review: the working tree is clean.".into());
            }
            // Staging a file moves it from the snapshot into Git's list. Neither the revision
            // nor the prompt may depend on which one it came from.
            files.sort_by(|a, b| a.path.cmp(&b.path));
            let revision = Revision::LocalChanges {
                hash: content_hash(&files),
            };
            (
                files,
                revision,
                Owned::LocalChanges {
                    branch: snapshot.branch.clone(),
                },
            )
        }
        ReviewTarget::Branch => {
            let snapshot = ask
                .snapshot
                .as_ref()
                .ok_or("The repository is still loading.")?;
            let (files, base) = match &ask.comparison {
                Some((label, reference)) => {
                    (backend.branch_patch(snapshot, reference)?, label.clone())
                }
                None => (
                    ask.tip.clone().unwrap_or_default(),
                    "its latest commit".to_owned(),
                ),
            };
            if files.is_empty() {
                return Err(
                    "There is nothing to review: the branch has no changes of its own.".into(),
                );
            }
            let revision = Revision::Branch {
                name: snapshot.branch.clone(),
                head: snapshot.head.clone(),
            };
            (
                files,
                revision,
                Owned::Branch {
                    branch: snapshot.branch.clone(),
                    base,
                },
            )
        }
        ReviewTarget::PullRequest(_) => {
            let (owned, files) = ask.pr.clone().ok_or("The pull request is still loading.")?;
            let Owned::PullRequest { number, head, .. } = &owned else {
                unreachable!("a pull request subject")
            };
            let revision = Revision::PullRequest {
                number: *number,
                head: head.clone(),
            };
            (files, revision, owned)
        }
    };
    let paths: Vec<String> = files.iter().map(|f| f.path.clone()).collect();
    let context = backend.context(&ask.root, &ask.branch, &paths, ask.read_plan)?;
    let outgoing = prepare(
        &subject,
        &files,
        &context,
        &ask.instructions,
        ask.tests,
        &ask.runner,
    );
    let key = key_of(&outgoing);
    let change_key = change_key(
        &subject,
        &files,
        &context,
        &ask.instructions,
        ask.tests,
        &ask.runner,
    );
    let (cached, cached_key) = ask
        .store
        .as_ref()
        .and_then(|store| match store.cached_guide(&revision, &key) {
            Some(guide) => Some((guide, key.clone())),
            None => store.cached_change(&revision, &change_key),
        })
        .unzip();
    // Who wrote the cached guide, when an automation did.
    let by = ask
        .store
        .as_ref()
        .filter(|_| cached.is_some())
        .and_then(|store| store.get(&revision, jobs::JobKind::Guide))
        .and_then(|record| crate::automations::engine::label(&record.trigger));
    Ok(Gathered {
        files,
        revision,
        subject,
        context,
        instructions: ask.instructions,
        read_plan: ask.read_plan,
        outgoing,
        key,
        change_key,
        cached_key,
        cwd: ask.root,
        cached,
        by,
    })
}

pub(super) fn prepare(
    subject: &Owned,
    files: &[FileDiff],
    context: &RepoContext,
    instructions: &str,
    tests: TestsMode,
    runner: &Runner,
) -> Outgoing {
    let subject = match subject {
        Owned::LocalChanges { branch } => Subject::LocalChanges { branch },
        Owned::Branch { branch, base } => Subject::Branch { branch, base },
        Owned::PullRequest {
            number,
            title,
            body,
            head,
            base,
            ..
        } => Subject::PullRequest {
            number: *number,
            title,
            body,
            head,
            base,
            patch: files,
        },
    };
    send::prepare(Inputs {
        subject,
        files,
        context,
        instructions,
        tests,
        harness: runner.harness,
        model: runner.model.as_deref(),
        effort: runner.effort.as_deref(),
        place: &runner.place,
    })
}

pub(super) fn key_of(o: &Outgoing) -> String {
    jobs::cache_key(
        o.harness,
        o.model.as_deref(),
        o.effort.as_deref(),
        &o.prompt,
        format::SCHEMA_VERSION,
    )
}

/// The key of a pull request's guide had its title and description been blank: the same while
/// only they change. Empty for local changes and a branch, whose requests hold no such words.
fn change_key(
    subject: &Owned,
    files: &[FileDiff],
    context: &RepoContext,
    instructions: &str,
    tests: TestsMode,
    runner: &Runner,
) -> String {
    let mut subject = subject.clone();
    let Owned::PullRequest { title, body, .. } = &mut subject else {
        return String::new();
    };
    title.clear();
    body.clear();
    key_of(&prepare(&subject, files, context, instructions, tests, runner))
}

/// The local changes' revision: what the patch says, so the same edits are the same guide.
pub(super) fn content_hash(files: &[FileDiff]) -> String {
    let mut h = blake3::Hasher::new();
    for f in files {
        h.update(f.path.as_bytes());
        h.update(b"\0");
        // Only the last file of a Git patch keeps its final newline.
        let unified = f.unified.strip_suffix('\n').unwrap_or(&f.unified);
        h.update(unified.as_bytes());
        h.update(b"\0");
    }
    h.finalize().to_hex().to_string()
}

/// `gathered` prepared again when the card no longer says what would be sent: the runner or
/// the standing instructions changed since.
pub(super) fn refreshed(s: &State, gathered: &Gathered) -> Option<Gathered> {
    let session = s.review_ui.real.as_ref()?;
    let runner = &session.runner;
    let instructions = session
        .instructions
        .as_deref()
        .unwrap_or(&s.settings.guide.instructions);
    let tests = s.settings.guide.tests;
    let o = &gathered.outgoing;
    if o.harness == runner.harness
        && o.model == runner.model
        && o.effort == runner.effort
        && o.place == runner.place
        && o.tests == tests
        && gathered.instructions == instructions
    {
        return None;
    }
    let outgoing = prepare(
        &gathered.subject,
        &gathered.files,
        &gathered.context,
        instructions,
        tests,
        runner,
    );
    Some(Gathered {
        files: gathered.files.clone(),
        revision: gathered.revision.clone(),
        subject: gathered.subject.clone(),
        context: gathered.context.clone(),
        instructions: instructions.to_owned(),
        read_plan: gathered.read_plan,
        key: key_of(&outgoing),
        change_key: change_key(
            &gathered.subject,
            &gathered.files,
            &gathered.context,
            instructions,
            tests,
            runner,
        ),
        cached_key: None,
        outgoing,
        cwd: gathered.cwd.clone(),
        cached: None,
        by: None,
    })
}

pub(super) fn empty_gathered() -> Gathered {
    let context = RepoContext {
        glossary: None,
        generated: Vec::new(),
        plan: None,
    };
    let runner = Runner {
        harness: Harness::Claude,
        model: None,
        effort: None,
        place: HERE.into(),
        blocked: None,
    };
    let subject = Owned::LocalChanges {
        branch: String::new(),
    };
    let outgoing = prepare(&subject, &[], &context, "", TestsMode::Last, &runner);
    Gathered {
        files: Vec::new(),
        revision: Revision::LocalChanges {
            hash: String::new(),
        },
        subject,
        context,
        instructions: String::new(),
        read_plan: false,
        key: key_of(&outgoing),
        change_key: String::new(),
        cached_key: None,
        outgoing,
        cwd: PathBuf::new(),
        cached: None,
        by: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local::fixture::Repo;
    use std::fs;

    /// What a local guide is given for `repo` as it is now.
    fn read(repo: &Repo) -> Gathered {
        let snapshot = slice_core::read::snapshot(&repo.root).unwrap();
        gather(Ask {
            target: ReviewTarget::LocalChanges,
            location: Location::Local(repo.root.clone()),
            root: snapshot.target.root.clone(),
            branch: snapshot.target.branch.clone(),
            snapshot: Some(snapshot.target),
            entries: snapshot.changes,
            comparison: None,
            tip: None,
            pr: None,
            read_plan: false,
            instructions: String::new(),
            tests: TestsMode::Last,
            runner: Runner {
                harness: Harness::Claude,
                model: None,
                effort: None,
                place: HERE.into(),
                blocked: None,
            },
            store: None,
        })
        .unwrap()
    }

    /// `m.rs` committed, then edited.
    fn edited() -> Repo {
        let repo = Repo::new();
        fs::write(repo.root.join("m.rs"), "fn m() {}\n").unwrap();
        repo.git(&["add", "."]);
        repo.git(&["commit", "-m", "base"]);
        fs::write(repo.root.join("m.rs"), "fn m() { edit(); }\n").unwrap();
        repo
    }

    #[test]
    fn staging_an_untracked_file_keeps_the_revision_and_the_prompt() {
        let repo = edited();
        let multibyte = "\u{65e5}".repeat(300) + "\n";
        let cases: Vec<(&str, Vec<u8>)> = vec![
            ("one line", b"one\n".into()),
            ("two lines", b"one\ntwo\n".into()),
            ("one line, no newline at the end", b"one".into()),
            ("two lines, no newline at the end", b"one\ntwo".into()),
            ("a blank last line", b"one\n\n".into()),
            ("empty", Vec::new()),
            ("CRLF", b"one\r\ntwo\r\n".into()),
            ("CRLF, no newline at the end", b"one\r\ntwo".into()),
            ("binary", b"a\0b\n".into()),
            ("not UTF-8", b"text\xff\n".into()),
            ("large", b"0123456789\n".repeat(60_000)),
            ("large, multibyte", multibyte.repeat(700).into()),
            (
                "large, multibyte, one byte on",
                ["a", &multibyte.repeat(700)].concat().into(),
            ),
            (
                "large, multibyte, two bytes on",
                ["ab", &multibyte.repeat(700)].concat().into(),
            ),
            ("4999 lines", b"x\n".repeat(4999)),
            ("large, 5000 lines", b"x\n".repeat(5000)),
            ("the longest line", vec![b'x'; 16 * 1024]),
        ];
        let mut wrong = Vec::new();
        let mut revisions = Vec::new();
        for (what, bytes) in &cases {
            // Before and after the tracked edit, in Git's order.
            for path in ["a.rs", "z.rs"] {
                fs::write(repo.root.join(path), bytes).unwrap();
                let before = read(&repo);
                repo.git(&["add", path]);
                let after = read(&repo);
                if before.revision != after.revision
                    || before.outgoing.prompt != after.outgoing.prompt
                {
                    wrong.push(format!("{path}: {what}"));
                }
                if path == "a.rs"
                    && !what.starts_with("large")
                    && !["binary", "not UTF-8"].contains(what)
                {
                    revisions.push((*what, before.revision));
                }
                repo.git(&["rm", "-q", "-f", path]);
            }
        }
        assert!(wrong.is_empty(), "changed by staging alone: {wrong:#?}");
        // Any two of those contents are a real edit apart. Files without a text preview are left out.
        for (i, (what, revision)) in revisions.iter().enumerate() {
            for (other, r) in &revisions[..i] {
                assert_ne!(revision, r, "{what} reads as {other}");
            }
        }
    }

    #[test]
    fn a_file_edited_after_staging_reads_as_it_is_now() {
        let repo = edited();
        let file = repo.root.join("a.rs");
        fs::write(&file, "one\n").unwrap();
        let first = read(&repo).revision;
        fs::write(&file, "one\ntwo\n").unwrap();
        let untracked = read(&repo).revision;
        assert_ne!(first, untracked, "an edit to an untracked file");
        fs::write(&file, "one\n").unwrap();
        repo.git(&["add", "a.rs"]);
        fs::write(&file, "one\ntwo\n").unwrap();
        let partly = read(&repo).revision;
        assert_eq!(partly, untracked, "staged and unstaged edits together");
        repo.git(&["add", "a.rs"]);
        assert_eq!(read(&repo).revision, untracked);
        fs::write(&file, "one\nTWO\n").unwrap();
        assert_ne!(read(&repo).revision, untracked, "an edit to a staged file");
    }

    #[test]
    fn files_are_read_in_path_order() {
        let repo = edited();
        for path in ["z.rs", "a.rs", "B.rs"] {
            fs::write(repo.root.join(path), "x\n").unwrap();
        }
        let before = read(&repo);
        assert_eq!(before.outgoing.changed, ["B.rs", "a.rs", "m.rs", "z.rs"]);
        // Git's own order follows this setting.
        fs::write(repo.root.join(".git/order"), "z.rs\n").unwrap();
        repo.git(&["config", "diff.orderFile", ".git/order"]);
        repo.git(&["add", "."]);
        let after = read(&repo);
        assert_eq!(after.outgoing.prompt, before.outgoing.prompt);
        assert_eq!(after.revision, before.revision);
    }
}
