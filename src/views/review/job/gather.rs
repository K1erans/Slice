//! Reading what a guide job will be given, off the UI thread: the real patch at one revision,
//! the repository context, and the request the summary card shows.
use std::path::PathBuf;
use std::thread::{self, JoinHandle};

use slice_core::context::RepoContext;
use slice_core::harness::Harness;

use super::{Gathered, HERE, Owned, Runner};
use crate::guide::send::{self, Inputs, Outgoing, Subject};
use crate::guide::{ReviewTarget, doors, format};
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
    runner: Runner,
    store: StoreAt,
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

pub(super) fn begin_gathering(
    s: &State,
    target: &ReviewTarget,
    runner: &Runner,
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
            let owned = Owned::PullRequest {
                number: *n,
                title: p.title.clone(),
                body: p.body.clone(),
                head,
                base: p.base.clone(),
                declared: doors::declared(&p.body),
            };
            (None, None, Some((owned, p.files.clone())))
        }
    };
    let store = super::store_at(s, target).ok_or("Open a repository to write a guide.")?;
    // A pull request's context is read in the inbox's checkout, for the PR's head branch.
    let (root, branch) = match (target, &snapshot) {
        (ReviewTarget::PullRequest(n), _) => {
            let head = s
                .github
                .live
                .as_ref()
                .and_then(|l| l.prs.iter().find(|p| p.number == *n));
            (
                location.path().to_owned(),
                head.map(|p| p.head.clone()).unwrap_or_default(),
            )
        }
        (_, Some(t)) => (t.root.clone(), t.branch.clone()),
        (_, None) => return Err(loading()),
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
        pr,
        read_plan: s.settings.guide.read_plan,
        instructions: s.settings.guide.instructions.clone(),
        runner: runner.clone(),
        store,
    };
    Ok(thread::spawn(move || gather(ask)))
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
    let outgoing = prepare(&subject, &files, &context, &ask.instructions, &ask.runner);
    let key = key_of(&outgoing);
    let cached = ask
        .store
        .open()
        .and_then(|store| store.cached_guide(&revision, &key));
    Ok(Gathered {
        files,
        revision,
        subject,
        context,
        instructions: ask.instructions,
        read_plan: ask.read_plan,
        outgoing,
        key,
        cwd: ask.root,
        cached,
    })
}

pub(super) fn prepare(
    subject: &Owned,
    files: &[FileDiff],
    context: &RepoContext,
    instructions: &str,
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

/// The local changes' revision: what the patch says, so the same edits are the same guide.
pub(super) fn content_hash(files: &[FileDiff]) -> String {
    let mut h = blake3::Hasher::new();
    for f in files {
        h.update(f.path.as_bytes());
        h.update(b"\0");
        h.update(f.unified.as_bytes());
        h.update(b"\0");
    }
    h.finalize().to_hex().to_string()
}

/// `gathered` prepared again when the card no longer says what would be sent: the runner or
/// the standing instructions changed since.
pub(super) fn refreshed(s: &State, gathered: &Gathered) -> Option<Gathered> {
    let runner = &s.review_ui.real.as_ref()?.runner;
    let instructions = &s.settings.guide.instructions;
    let o = &gathered.outgoing;
    if o.harness == runner.harness
        && o.model == runner.model
        && o.effort == runner.effort
        && o.place == runner.place
        && gathered.instructions == *instructions
    {
        return None;
    }
    let outgoing = prepare(
        &gathered.subject,
        &gathered.files,
        &gathered.context,
        instructions,
        runner,
    );
    Some(Gathered {
        files: gathered.files.clone(),
        revision: gathered.revision.clone(),
        subject: gathered.subject.clone(),
        context: gathered.context.clone(),
        instructions: instructions.clone(),
        read_plan: gathered.read_plan,
        key: key_of(&outgoing),
        outgoing,
        cwd: gathered.cwd.clone(),
        cached: None,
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
    let outgoing = prepare(&subject, &[], &context, "", &runner);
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
        outgoing,
        cwd: PathBuf::new(),
        cached: None,
    }
}
