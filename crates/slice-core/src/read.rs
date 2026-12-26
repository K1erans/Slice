//! Read a checkout without touching the index. Every value used to validate an
//! action comes from the same probe used for the preview.
mod changes;
mod patches;
#[cfg(test)]
mod tests;

use super::{Result, Snapshot, Target, actions, command, git, run};
use crate::{Branch, Commit, FileStat, MergeInProgress, Stash, Tag};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

pub use patches::{branch_patch, patch, worktree_patch};

pub fn snapshot(path: &Path) -> Result<Snapshot> {
    let (mut state, unreadable) = probe(path, true)?;
    let root = &state.target.root;
    patches::load_changes(root, &mut state.changes, &unreadable)?;
    if let Some(merge) = &mut state.merge {
        // A file over the budget is resolved outside Slice, like one too large to parse.
        let mut budget = patches::TOTAL_BYTES;
        merge.files = state
            .changes
            .iter()
            .filter(|e| e.conflict)
            .map(|e| {
                let mut file = actions::conflict(root, &e.path);
                let size: usize = (file.hunks.iter())
                    .map(|h| 64 + patches::json_len(&h.ours) + patches::json_len(&h.theirs))
                    .sum();
                if size > budget {
                    file.hunks.clear();
                } else {
                    budget -= size;
                }
                file
            })
            .collect();
    }
    if !state.target.head.is_empty() {
        state.commits = history(&state.target, &state.tags)?;
    }
    Ok(state)
}

pub fn target(path: &Path) -> Result<Target> {
    Ok(probe(path, false)?.0.target)
}

pub(super) struct Stamps {
    full: blake3::Hasher,
    local: blake3::Hasher,
}

impl Stamps {
    fn new() -> Self {
        Self {
            full: blake3::Hasher::new(),
            local: blake3::Hasher::new(),
        }
    }

    pub(super) fn update(&mut self, bytes: &[u8]) -> &mut Self {
        self.full.update(bytes);
        self.local.update(bytes);
        self
    }

    pub(super) fn update_remote(&mut self, bytes: &[u8]) -> &mut Self {
        self.full.update(bytes);
        self
    }

    fn finish(self) -> (String, String) {
        (
            self.full.finalize().to_hex().to_string(),
            self.local.finalize().to_hex().to_string(),
        )
    }
}

fn probe(path: &Path, preview_stashes: bool) -> Result<(Snapshot, HashSet<String>)> {
    let top = git(path, &["rev-parse", "--show-toplevel"])?;
    let root = PathBuf::from(top.strip_suffix('\n').unwrap_or(&top));
    let mut stamps = Stamps::new();
    let status = changes::status(&root, &mut stamps)?;
    let mut target = Target {
        root,
        head: status.head,
        branch: status.branch,
        detached: status.detached,
        remote: None,
        upstream: None,
        stamp: String::new(),
        local_stamp: String::new(),
    };
    let (name, email) = config(&mut target, &mut stamps)?;
    let (mut branches, tags) = refs(&mut target, &mut stamps)?;
    let current = if target.detached || target.head.is_empty() {
        branches.insert(
            0,
            Branch {
                name: target.branch.clone(),
                ahead: 0,
                behind: 0,
                published: false,
                last_commit_summary: String::new(),
                last_commit_age: String::new(),
                author: String::new(),
                pull_request: None,
            },
        );
        0
    } else {
        branches
            .iter()
            .position(|b| b.name == target.branch)
            .ok_or("The checked out branch changed. Refresh to try again.")?
    };
    let stashes = stashes(&target.root, &mut stamps, preview_stashes)?;
    let operation = operation(&target.root, &mut stamps)?;
    let merge = (operation.is_some() || status.entries.iter().any(|e| e.conflict)).then(|| {
        MergeInProgress {
            from: operation.unwrap_or_else(|| "Unmerged changes".into()),
            into: target.branch.clone(),
            files: Vec::new(),
        }
    });
    let (stamp, local_stamp) = stamps.finish();
    target.stamp = stamp;
    target.local_stamp = local_stamp;
    Ok((
        Snapshot {
            target,
            branches,
            current,
            changes: status.entries,
            commits: Vec::new(),
            tags,
            stashes,
            merge,
            name,
            email,
        },
        status.unreadable,
    ))
}

fn config(target: &mut Target, stamp: &mut Stamps) -> Result<(String, String)> {
    let result = run(
        &target.root,
        &[
            "config",
            "--null",
            "--get-regexp",
            // A clean conversion can change what git add writes without
            // changing the bytes or porcelain status of an untracked file.
            concat!(
                r"^((user|author|committer|remote|branch|url)\..*|",
                r"core\.(autocrlf|eol|safecrlf|attributesfile|checkroundtripencoding)|",
                r"filter\..*\.(clean|process|required))$",
            ),
        ],
        None,
    )?;
    // --get-regexp exits 1 if none of the keys exist.
    if !result.status.success() && result.status.code() != Some(1) {
        return Err(command::failure(&result));
    }
    stamp.update(&result.stdout);
    let config = std::str::from_utf8(&result.stdout).map_err(|_| "Non-UTF-8 Git configuration.")?;
    let (mut name, mut email) = (String::new(), String::new());
    let mut remotes = HashSet::new();
    for line in config.split_terminator('\0') {
        let (key, value) = line.split_once('\n').unwrap_or((line, ""));
        match key {
            "user.name" => name = value.into(),
            "user.email" => email = value.into(),
            _ => {
                if let Some((remote, _)) =
                    key.strip_prefix("remote.").and_then(|v| v.rsplit_once('.'))
                {
                    remotes.insert(remote);
                }
            }
        }
    }
    target.remote = if remotes.contains("origin") {
        Some("origin".into())
    } else if remotes.len() == 1 {
        remotes.into_iter().next().map(str::to_owned)
    } else {
        None
    };
    // Git also supports author.* and per-process overrides. Do not display
    // an inferred host identity as if the user configured it.
    let author = run(
        &target.root,
        &["-c", "user.useConfigOnly=true", "var", "GIT_AUTHOR_IDENT"],
        None,
    )?;
    if author.status.success() {
        let ident = std::str::from_utf8(&author.stdout).map_err(|_| "Non-UTF-8 Git identity.")?;
        let (author, rest) = ident.rsplit_once(" <").ok_or("Invalid Git identity.")?;
        let (address, _) = rest.split_once('>').ok_or("Invalid Git email.")?;
        name = author.into();
        email = address.into();
        stamp
            .update(name.as_bytes())
            .update(&[0])
            .update(email.as_bytes());
    }
    Ok((name, email))
}

// Only the first fields are stable. Relative dates must never invalidate a
// preview. Resolve the upstream from Git, including custom fetch refspecs.
const REFS: &str = concat!(
    "--format=%(refname)%00%(objectname)%00%(symref)%00%(upstream:remotename)%00",
    "%(upstream:remoteref)%00%(upstream:track,nobracket)%00%(subject)%00",
    "%(creatordate:relative)%00%(authorname)%00%(*objectname)%00%(taggername)%00",
    "%(if:equals=tag)%(objecttype)%(then)%(contents)%(end)%00"
);

fn refs(target: &mut Target, stamp: &mut Stamps) -> Result<(Vec<Branch>, Vec<Tag>)> {
    let output = git(&target.root, &["for-each-ref", REFS])?;
    let mut branches = Vec::new();
    let mut tags = Vec::new();
    for record in output.split_terminator("\0\n") {
        let fields: Vec<_> = record.split('\0').collect();
        let [
            reference,
            sha,
            symref,
            remote,
            upstream,
            track,
            subject,
            age,
            author,
            peeled,
            tagger,
            message,
        ] = fields[..]
        else {
            return Err("Unexpected Git reference format.".into());
        };
        let fetch_owned = reference.starts_with("refs/remotes/") || reference.starts_with("refs/tags/");
        for (idx, field) in fields[..6].iter().enumerate() {
            if fetch_owned || idx == 5 {
                stamp.update_remote(field.as_bytes()).update_remote(&[0]);
            } else {
                stamp.update(field.as_bytes()).update(&[0]);
            }
        }
        if !symref.is_empty() {
            continue;
        }
        if let Some(name) = reference.strip_prefix("refs/tags/") {
            tags.push(Tag {
                name: name.into(),
                sha: if peeled.is_empty() { sha } else { peeled }.into(),
                oid: sha.into(),
                message: message.trim_end().into(),
                tagger: tagger.into(),
                age: age.into(),
                pushed: false,
            });
            continue;
        }
        let remote_branch = reference.strip_prefix("refs/remotes/");
        let name = if let Some(name) = remote_branch {
            format!("{}{name}", actions::REMOTE_PREFIX)
        } else if let Some(name) = reference.strip_prefix("refs/heads/") {
            name.to_owned()
        } else {
            continue;
        };
        if name == target.branch && !target.detached {
            if sha != target.head {
                return Err("The checked out branch changed. Refresh to try again.".into());
            }
            if !remote.is_empty() {
                target.remote = Some(remote.into());
                target.upstream = upstream.strip_prefix("refs/heads/").map(str::to_owned);
            }
        }
        let mut branch = Branch {
            name,
            ahead: 0,
            behind: 0,
            published: remote_branch.is_some() || (!remote.is_empty() && track != "gone"),
            last_commit_summary: subject.into(),
            last_commit_age: age.into(),
            author: author.into(),
            pull_request: None,
        };
        for part in track.split(", ") {
            if let Some(n) = part.strip_prefix("ahead ") {
                branch.ahead = n.parse().map_err(|_| "Invalid upstream commit count.")?;
            } else if let Some(n) = part.strip_prefix("behind ") {
                branch.behind = n.parse().map_err(|_| "Invalid upstream commit count.")?;
            }
        }
        branches.push(branch);
    }
    Ok((branches, tags))
}

fn operation(root: &Path, stamp: &mut Stamps) -> Result<Option<String>> {
    let dir = git(root, &["rev-parse", "--absolute-git-dir"])?;
    let dir = Path::new(dir.strip_suffix('\n').unwrap_or(&dir));
    // Flags like skip-worktree can change without any porcelain status
    // change. Git keeps this index in the individual worktree’s directory.
    changes::digest_file(dir, "index", stamp, 0)?;
    let mut operation = None;
    for (file, label) in [
        ("MERGE_HEAD", "Merge"),
        ("REVERT_HEAD", "Revert"),
        ("CHERRY_PICK_HEAD", "Cherry-pick"),
    ] {
        match std::fs::read_to_string(dir.join(file)) {
            Ok(ids) => {
                stamp.update(file.as_bytes()).update(ids.as_bytes());
                operation = Some(format!(
                    "{label} · {}",
                    ids.trim().chars().take(10).collect::<String>()
                ));
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(format!("Cannot read {file}. {err}")),
        }
    }
    if operation.is_some() {
        changes::digest_file(dir, "MERGE_MSG", stamp, 0)?;
    }
    Ok(operation)
}

fn stashes(root: &Path, stamp: &mut Stamps, preview: bool) -> Result<Vec<Stash>> {
    let list = git(root, &["stash", "list", "-z", "--format=%H%x00%gs%x00%cr"])?;
    let mut fields = list.split_terminator('\0');
    let mut stashes = Vec::new();
    let mut budget = patches::TOTAL_BYTES;
    while let Some(sha) = fields.next() {
        let subject = fields.next().ok_or("Missing stash message.")?;
        let age = fields.next().ok_or("Missing stash date.")?;
        stamp
            .update(sha.as_bytes())
            .update(subject.as_bytes())
            .update(&[0]);
        let (prefix, message) = subject.split_once(": ").unwrap_or(("", subject));
        let branch = prefix
            .strip_prefix("On ")
            .or_else(|| prefix.strip_prefix("WIP on "))
            .unwrap_or("");
        stashes.push(Stash {
            index: stashes.len(),
            branch: branch.into(),
            message: message.into(),
            age: age.into(),
            files: if preview && stashes.len() < 3 {
                patches::stash(root, sha, &mut budget)?
            } else {
                Vec::new()
            },
        });
    }
    Ok(stashes)
}

/// The commits on HEAD that `base` doesn't have, newest first, at most 100. No files: [`patch`]
/// reads one commit's.
pub fn commits(root: &Path, base: &str) -> Result<Vec<Commit>> {
    // Git would read a base like --output=x as an option.
    if base.is_empty() || base.starts_with('-') {
        return Err("That base is not a branch or commit.".into());
    }
    let log = git(
        root,
        &[
            "log",
            "--no-show-signature",
            "-z",
            "--format=%H%x00%s%x00%b%x00%an%x00%ar",
            "-n100",
            &format!("{base}..HEAD"),
            "--",
        ],
    )?;
    let mut commits = Vec::new();
    let mut fields = log.split_terminator('\0');
    while let Some(sha) = fields.next() {
        let summary = fields.next().ok_or("Missing commit subject.")?;
        let body = fields.next().ok_or("Missing commit body.")?;
        let author = fields.next().ok_or("Missing commit author.")?;
        let age = fields.next().ok_or("Missing commit date.")?;
        commits.push(Commit {
            stats: None,
            sha: sha.trim_start_matches('\n').into(),
            summary: summary.into(),
            description: body.trim_end().into(),
            author: author.into(),
            author_initials: crate::initials(author),
            age: age.into(),
            unpushed: false,
            tags: Vec::new(),
            files: Vec::new(),
        });
    }
    Ok(commits)
}

fn history(target: &Target, tags: &[Tag]) -> Result<Vec<Commit>> {
    let log = git(
        &target.root,
        &[
            "log",
            "--no-show-signature",
            "-z",
            "--format=%H%x00%s%x00%b%x00%an%x00%ar",
            "-n500",
            &target.head,
            "--",
        ],
    )?;
    let local = git(
        &target.root,
        &[
            "rev-list",
            "-n500",
            &target.head,
            "--not",
            "--remotes",
            "--",
        ],
    )?;
    let local: HashSet<_> = local.lines().collect();
    let mut commits = Vec::new();
    let mut fields = log.split_terminator('\0');
    while let Some(sha) = fields.next() {
        let summary = fields.next().ok_or("Missing commit subject.")?;
        let body = fields.next().ok_or("Missing commit body.")?;
        let author = fields.next().ok_or("Missing commit author.")?;
        let age = fields.next().ok_or("Missing commit date.")?;
        commits.push(Commit {
            stats: None,
            sha: sha.into(),
            summary: summary.into(),
            description: body.trim_end().into(),
            author: author.into(),
            author_initials: crate::initials(author),
            age: age.into(),
            unpushed: local.contains(sha),
            tags: tags
                .iter()
                .filter(|t| t.sha == sha)
                .map(|t| t.name.clone())
                .collect(),
            files: Vec::new(),
        });
    }
    if let Some(tip) = commits.first_mut() {
        tip.files = patch(&target.root, &tip.sha)?;
    }
    Ok(commits)
}

/// Each commit's changed files and line counts, keyed by SHA, without reading the patches.
/// Merges count against their first parent, as [`patch`] shows them. Paths are for display,
/// so a non-UTF-8 name is shown lossily instead of failing the batch.
pub fn stats(root: &Path, shas: &[String]) -> Result<HashMap<String, Vec<FileStat>>> {
    for sha in shas {
        actions::commit_id(sha)?;
    }
    let mut args = vec!["show", "-z", "-M", "--no-show-signature", "--root", "--diff-merges=first-parent", "--format=%x01%H", "--numstat"];
    args.extend(shas.iter().map(String::as_str));
    args.push("--");
    let out = run(root, &args, None)?;
    if !out.status.success() {
        return Err(command::failure(&out));
    }
    Ok(parse_numstat(&String::from_utf8_lossy(&out.stdout)))
}

/// `\x01<sha>\0` then `added\tdeleted\tpath\0` per file; a rename leaves the path empty and
/// follows with `old\0new\0`; a binary file counts `-`.
fn parse_numstat(out: &str) -> HashMap<String, Vec<FileStat>> {
    let mut map = HashMap::new();
    let mut fields = out.split_terminator('\0');
    let mut current = None;
    while let Some(field) = fields.next() {
        // Only a record boundary can introduce a commit. Both rename paths
        // are consumed below, even when they begin with the marker byte.
        if let Some(sha) = field.strip_prefix('\x01') {
            current = Some(map.entry(sha.to_owned()).or_insert_with(Vec::new));
            continue;
        }
        let Some(files) = &mut current else { continue };
        let mut parts = field.trim_start_matches('\n').splitn(3, '\t');
        let (Some(adds), Some(dels), Some(path)) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        let path = if path.is_empty() {
            fields.next();
            fields.next().unwrap_or_default()
        } else {
            path
        };
        files.push(FileStat {
            path: path.into(),
            additions: adds.parse().unwrap_or(0),
            deletions: dels.parse().unwrap_or(0),
        });
    }
    map
}
