//! The data the Git layer reads and acts on. Every type crosses the wire to a remote
//! repository, so all of them are plain serde data.
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub type Result<T> = std::result::Result<T, String>;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Target {
    pub root: PathBuf,
    pub branch: String,
    pub head: String,
    pub remote: Option<String>,
    pub upstream: Option<String>,
    pub stamp: String,
    /// Digest of everything `git fetch` leaves untouched (working-tree file bytes including
    /// binary and oversized files, index, config, local branches, stashes and merge state).
    /// Empty only when an older remote server omits it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub local_stamp: String,
    pub detached: bool,
}

impl Target {
    /// True when every non-fetch part of the checkout is identical to `other`.
    pub fn same_local_state(&self, other: &Self) -> bool {
        !self.local_stamp.is_empty()
            && self.local_stamp == other.local_stamp
            && self.root == other.root
            && self.head == other.head
            && self.branch == other.branch
            && self.detached == other.detached
            && self.remote == other.remote
            && self.upstream == other.upstream
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Entry {
    pub path: String,
    pub status: FileStatus,
    pub staged: Option<FileDiff>,
    pub unstaged: Option<FileDiff>,
    pub original: Option<String>,
    pub conflict: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Snapshot {
    pub target: Target,
    pub branches: Vec<Branch>,
    pub current: usize,
    pub changes: Vec<Entry>,
    pub commits: Vec<Commit>,
    pub tags: Vec<Tag>,
    pub stashes: Vec<Stash>,
    pub merge: Option<MergeInProgress>,
    pub name: String,
    pub email: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Action {
    Stage(Vec<String>),
    Unstage(Vec<String>),
    Discard(String),
    Ignore(String),
    Commit(String),
    Identity(String, String),
    Fetch,
    Push,
    Pull,
    Publish,
    Create(String),
    Switch(String),
    Rename(String, String),
    Delete(String),
    Merge(String),
    Undo(String),
    Revert(String),
    Stash,
    Apply(usize),
    Pop(usize),
    Drop(usize),
    Tag(String, String, String),
    PushTag(String),
    DeleteTag(String),
    Resolve(ConflictFile),
    Continue,
    Abort,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Branch {
    pub name: String,
    /// Commits ahead of / behind its upstream.
    pub ahead: usize,
    pub behind: usize,
    /// Has an upstream on origin.
    pub published: bool,
    pub last_commit_summary: String,
    pub last_commit_age: String,
    pub author: String,
    /// Number of an open PR from this branch, if any.
    pub pull_request: Option<u32>,
}

/// Mock data does not produce every status yet; the views handle all of them.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum FileStatus {
    Added,
    Modified,
    Deleted,
    Renamed,
}

/// One file's change as unified diff text (hunks only, starting at `@@`).
/// Render with `rune_kit::diff` (see `views/diff.rs`).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FileDiff {
    /// Blob for this side of a GitHub file change, when supplied.
    pub blob: Option<String>,
    pub path: String,
    /// Old path before a rename, when Git or GitHub reported one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous: Option<String>,
    pub unified: String,
    /// The whole file after the change, when known: lets a diff expand the unchanged
    /// lines around its hunks (the text before the change is derived from it and the
    /// hunks, see `views::diff::model`).
    pub head: Option<std::sync::Arc<str>>,
}

impl FileDiff {
    pub fn new(path: &str, unified: &str) -> Self {
        Self {
            blob: None,
            path: path.into(),
            previous: None,
            unified: unified.into(),
            head: None,
        }
    }
    pub fn additions(&self) -> usize {
        self.unified.lines().filter(|l| l.starts_with('+') && (self.unified.starts_with("@@") || !l.starts_with("+++"))).count()
    }
    pub fn deletions(&self) -> usize {
        self.unified.lines().filter(|l| l.starts_with('-') && (self.unified.starts_with("@@") || !l.starts_with("---"))).count()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Commit {
    pub sha: String,
    pub summary: String,
    pub description: String,
    pub author: String,
    pub author_initials: String,
    pub age: String,
    /// Not yet pushed to origin.
    pub unpushed: bool,
    pub tags: Vec<String>,
    pub files: Vec<FileDiff>,
    /// Per-file line counts read without the patch (local repositories load patches only
    /// for the open commit). `None` until read; the demo derives them from `files`.
    pub stats: Option<Vec<FileStat>>,
}

impl Commit {
    pub fn short_sha(&self) -> &str {
        // By characters: a sha from an untrusted reply may not be ASCII.
        let end = self.sha.char_indices().nth(7).map_or(self.sha.len(), |(i, _)| i);
        &self.sha[..end]
    }

    /// The changed files with their line counts, or `None` while they are still being read.
    pub fn file_stats(&self) -> Option<std::borrow::Cow<'_, [FileStat]>> {
        if let Some(stats) = &self.stats {
            return Some(std::borrow::Cow::Borrowed(stats));
        }
        (!self.files.is_empty()).then(|| {
            std::borrow::Cow::Owned(
                self.files.iter().map(|f| FileStat { path: f.path.clone(), additions: f.additions(), deletions: f.deletions() }).collect(),
            )
        })
    }

    /// The pull request a merge or squash commit names: "Merge pull request #12 …" or "… (#12)".
    pub fn pull_request(&self) -> Option<u32> {
        let s = &self.summary;
        let digits = |t: &str| {
            let n: String = t.chars().take_while(char::is_ascii_digit).collect();
            n.parse().ok()
        };
        if let Some(rest) = s.strip_prefix("Merge pull request #") {
            return digits(rest);
        }
        let open = s.strip_suffix(')')?.rfind("(#")?;
        digits(&s[open + 2..])
    }
}

/// One file of a commit with its added and deleted line counts (binary files count 0).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileStat {
    pub path: String,
    pub additions: usize,
    pub deletions: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Stash {
    /// `stash@{0}` is newest.
    pub index: usize,
    pub message: String,
    pub branch: String,
    pub age: String,
    pub files: Vec<FileDiff>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Tag {
    pub name: String,
    pub sha: String,
    /// Raw `refs/tags/<name>` object ID (tag object for annotated tags, commit for lightweight).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub oid: String,
    /// Annotated tag message ("" for lightweight).
    pub message: String,
    pub tagger: String,
    pub age: String,
    /// Exists on origin.
    pub pushed: bool,
}

/// How a conflicted file was resolved.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Resolution {
    Ours,
    Theirs,
    Both,
    /// Edited by hand.
    Manual,
}

/// One conflict block inside a file.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ConflictHunk {
    /// Line in the merged file where the block starts.
    pub line: u32,
    pub ours: String,
    pub theirs: String,
    pub resolution: Option<Resolution>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ConflictFile {
    pub path: String,
    pub hunks: Vec<ConflictHunk>,
}

impl ConflictFile {
    pub fn resolved(&self) -> bool {
        self.hunks.iter().all(|h| h.resolution.is_some())
    }
}

/// A merge (or pull) that stopped on conflicts.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MergeInProgress {
    /// Branch being merged in ("origin/main").
    pub from: String,
    /// Branch checked out.
    pub into: String,
    pub files: Vec<ConflictFile>,
}

pub fn initials(name: &str) -> String {
    name.chars().take(2).collect::<String>().to_uppercase()
}
