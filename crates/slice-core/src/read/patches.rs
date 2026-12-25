//! One Git invocation per set of changes. The NUL-delimited raw records
//! identify paths in patch order, independent of quoting and prefix settings.
use crate::FileDiff;
use crate::{Entry, Result, actions, command, run};
use std::{
    collections::{HashMap, HashSet},
    path::Path,
};

// Budgets count the JSON-encoded size (see [`json_len`]), because a Snapshot crosses the Slice
// server's wire as one frame: a control byte costs six bytes there. A Snapshot carries at most
// six budgeted categories (untracked, staged and unstaged changes, the tip commit, the stash
// previews together, and merge conflicts), which leaves room for paths, history and refs.
pub(super) const FILE_BYTES: usize = 512 * 1024;
pub(super) const TOTAL_BYTES: usize = 2 * 1024 * 1024;
const _: () = assert!(6 * TOTAL_BYTES + 4 * 1024 * 1024 <= crate::protocol::MAX_FRAME);
const LARGE: &str = "Patch exceeds the preview limit. Inspect this change in Git.";
const BINARY: &str = "Binary or non-UTF-8 file. No text preview.";
const EMPTY: &str = "Empty file.";

pub fn patch(root: &Path, sha: &str) -> Result<Vec<FileDiff>> {
    actions::commit_id(sha)?;
    read(
        root,
        &[
            "show",
            "--format=",
            "--no-show-signature",
            "--root",
            "--diff-merges=first-parent",
        ],
        &[sha, "--"],
    )
}

/// Compare the committed branch with its fork point, excluding worktree edits.
pub fn branch_patch(target: &crate::Target, base: &str) -> Result<Vec<FileDiff>> {
    // Git would read a base like --output=x as an option.
    if base.starts_with('-') {
        return Err("Choose a branch to compare with.".into());
    }
    if &super::target(&target.root)? != target {
        return Err("The checkout changed. Refresh the repository to review it.".into());
    }
    read(
        &target.root,
        &["diff", "--merge-base"],
        &[base, &target.head, "--"],
    )
}

/// The checkout's uncommitted changes to tracked files, staged and unstaged together: HEAD against
/// the working tree, so a line number is the line a reader sees in the file now.
pub fn worktree_patch(target: &crate::Target) -> Result<Vec<FileDiff>> {
    if &super::target(&target.root)? != target {
        return Err("The checkout changed. Refresh the repository to review it.".into());
    }
    read(&target.root, &["diff"], &["HEAD", "--"])
}

/// One stash's files. The stash previews of a Snapshot share `budget`.
pub(super) fn stash(root: &Path, sha: &str, budget: &mut usize) -> Result<Vec<FileDiff>> {
    actions::commit_id(sha)?;
    // Use the same immutable stash for both reads. "stash show" compares
    // the working tree to the base, but Pop --index also restores parent 2.
    let mut files = read(root, &["stash", "show", "--include-untracked"], &[sha])?;
    let mut staged = read(
        root,
        &["diff"],
        &[&format!("{sha}^1"), &format!("{sha}^2"), "--"],
    )?;
    let shown: HashSet<_> = files.iter().map(|f| f.path.as_str()).collect();
    staged.retain(|f| !shown.contains(f.path.as_str()));
    files.extend(staged);
    for file in &mut files {
        if json_len(&file.unified) > *budget {
            file.unified = LARGE.into();
        }
        *budget = budget.saturating_sub(json_len(&file.unified));
    }
    Ok(files)
}

pub(super) fn load_changes(
    root: &Path,
    changes: &mut [Entry],
    unreadable: &HashSet<String>,
) -> Result<()> {
    let mut by_path: HashMap<_, _> = changes.iter_mut().map(|e| (e.path.clone(), e)).collect();
    if by_path.values().any(|e| e.staged.is_some()) {
        for diff in read(root, &["diff", "--cached", "--diff-filter=u"], &["--"])? {
            let entry = by_path
                .get_mut(&diff.path)
                .ok_or("The index changed. Refresh to try again.")?;
            entry.staged = Some(diff);
        }
    }
    // --ours avoids combined patches for conflicts. Their working file is
    // compared with stage two and can also be reviewed in the conflict view.
    // Skip worktree files this user cannot open so Git does not abort the whole load.
    if unreadable.is_empty() {
        if by_path.values().any(|e| e.unstaged.is_some()) {
            for diff in read(root, &["diff", "--ours", "--diff-filter=u"], &["--"])? {
                let entry = by_path
                    .get_mut(&diff.path)
                    .ok_or("The worktree changed. Refresh to try again.")?;
                entry.unstaged = Some(diff);
            }
        }
    } else {
        let paths: Vec<String> = by_path
            .values()
            .filter(|e| e.unstaged.is_some() && !unreadable.contains(&e.path))
            .map(|e| e.path.clone())
            .collect();
        let mut budget = TOTAL_BYTES;
        for chunk in paths.chunks(200) {
            let mut tail = Vec::with_capacity(1 + chunk.len());
            tail.push("--");
            tail.extend(chunk.iter().map(String::as_str));
            for mut diff in read(root, &["diff", "--ours", "--diff-filter=u"], &tail)? {
                if !fits(&diff.unified, budget) {
                    diff.unified = LARGE.into();
                } else {
                    budget -= json_len(&diff.unified);
                }
                let entry = by_path
                    .get_mut(&diff.path)
                    .ok_or("The worktree changed. Refresh to try again.")?;
                entry.unstaged = Some(diff);
            }
        }
    }
    Ok(())
}

fn read(root: &Path, command: &[&str], tail: &[&str]) -> Result<Vec<FileDiff>> {
    let mut args = command.to_vec();
    args.extend([
        "--raw",
        "-z",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        "--submodule=short",
        "--find-renames",
        "--no-relative",
        "--ignore-submodules=none",
    ]);
    let patch_index = args.len();
    args.push("--patch");
    args.extend_from_slice(tail);
    let (output, limited) = match run(root, &args, None) {
        Err(e) if e == command::TOO_LARGE => {
            args.remove(patch_index);
            (run(root, &args, None)?, true)
        }
        result => (result?, false),
    };
    if !output.status.success() {
        return Err(command::failure(&output));
    }
    if output.stdout.is_empty() {
        return Ok(Vec::new());
    }
    let (raw, text) = if limited {
        (&output.stdout[..], &[][..])
    } else {
        let separator = output
            .stdout
            .windows(2)
            .position(|b| b == [0, 0])
            .ok_or("Missing Git patch headers.")?;
        (&output.stdout[..separator], &output.stdout[separator + 2..])
    };
    let raw = std::str::from_utf8(raw).map_err(|_| "Cannot display a non-UTF-8 Git path.")?;
    let mut patches = sections(text);
    let mut records = raw.split_terminator('\0');
    let mut files = Vec::new();
    let mut budget = TOTAL_BYTES;
    while let Some(header) = records.next() {
        let status = header
            .rsplit_once(' ')
            .ok_or("Invalid Git patch header.")?
            .1;
        let first = records.next().ok_or("Missing Git path.")?;
        let path = if status.starts_with(['R', 'C']) {
            records.next().ok_or("Missing Git destination path.")?
        } else {
            first
        };
        let mut unified = if limited {
            LARGE.to_owned()
        } else {
            let section = patches.next().ok_or("Missing file patch.")?;
            if status == "T" {
                // A single raw type change is represented as deletion + creation.
                let next = patches.next().ok_or("Missing type change patch.")?;
                match (section, next) {
                    (Some(a), Some(b)) => format!("{}\n{}", hunks(a), hunks(b)),
                    _ => BINARY.into(),
                }
            } else {
                match section {
                    None => BINARY.into(),
                    Some(s) if status.starts_with('R') && !s.contains("\n@@ ") => {
                        format!("Renamed from {}", shown(first))
                    }
                    Some(s) => hunks(s).into(),
                }
            }
        };
        if !fits(&unified, budget) {
            unified = LARGE.into();
        } else {
            budget -= json_len(&unified);
        }
        files.push(FileDiff {
            path: path.into(),
            previous: status.starts_with('R').then(|| first.into()),
            unified,
            blob: None,
            head: None,
        });
    }
    if !limited && patches.next().is_some() {
        return Err("Git returned an unexpected number of file patches.".into());
    }
    Ok(files)
}

// Split raw bytes before decoding. A literal U+FFFD is valid text even
// when another file in the same Git invocation has malformed UTF-8.
fn sections(mut bytes: &[u8]) -> impl Iterator<Item = Option<&str>> {
    const MARKER: &[u8] = b"\ndiff --git ";
    bytes = bytes.strip_prefix(b"diff --git ").unwrap_or(bytes);
    std::iter::from_fn(move || {
        if bytes.is_empty() {
            return None;
        }
        let section = match bytes.windows(MARKER.len()).position(|w| w == MARKER) {
            Some(end) => {
                let section = &bytes[..end];
                bytes = &bytes[end + MARKER.len()..];
                section
            }
            None => std::mem::take(&mut bytes),
        };
        Some(
            std::str::from_utf8(section)
                .ok()
                .filter(|s| !s.contains('\0')),
        )
    })
}

fn hunks(section: &str) -> &str {
    if let Some(start) = section.find("\n@@ ") {
        &section[start + 1..]
    } else if section.contains("\nBinary files ") || section.contains("\nGIT binary patch") {
        BINARY
    } else if let Some(start) = section.find("\nold mode ") {
        section[start + 1..].trim_end()
    } else if section.contains("\nnew file mode ") {
        EMPTY
    } else {
        "No text changes to display."
    }
}

/// The bytes `text` takes inside a JSON string, as serde_json writes it.
pub(super) fn json_len(text: &str) -> usize {
    text.bytes()
        .map(|b| match b {
            b'"' | b'\\' | b'\n' | b'\r' | b'\t' | 0x08 | 0x0c => 2,
            0..0x20 => 6,
            _ => 1,
        })
        .sum()
}

/// A path as one line of diff text: Git allows any byte but NUL in a name, and a line
/// break would start a line the diff view reads as a hunk.
fn shown(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for c in path.chars() {
        if c.is_control() && c != '\t' {
            out.extend(c.escape_debug());
        } else {
            out.push(c);
        }
    }
    out
}

fn fits(text: &str, budget: usize) -> bool {
    json_len(text) <= FILE_BYTES.min(budget)
        && text.lines().take(5001).count() <= 5000
        && text.lines().all(|line| line.len() <= 16 * 1024)
}

/// An untracked file's diff, reading as [`read`] gives it once the file is staged: staging alone
/// must not look like an edit. A read cut by the preview limit stops one byte
/// past the budget.
pub(super) fn added(path: &str, content: Option<super::changes::Content>, budget: &mut usize) -> FileDiff {
    let Some((bytes, cut)) = content else {
        return FileDiff::new(path, "Preview unavailable for this file.");
    };
    // First: a preview cut inside a character would hide it.
    if bytes.contains(&0) {
        return FileDiff::new(path, BINARY);
    }
    let text = match std::str::from_utf8(&bytes) {
        Ok(text) => text,
        // Cut inside a character, not a file that isn't UTF-8.
        Err(e) if cut && e.error_len().is_none() => {
            return FileDiff::new(path, LARGE);
        }
        Err(_) => return FileDiff::new(path, BINARY),
    };
    if text.is_empty() {
        return FileDiff::new(path, EMPTY);
    }
    // Git leaves out a count of one.
    let mut unified = match text.lines().count() {
        1 => "@@ -0,0 +1 @@\n".to_owned(),
        n => format!("@@ -0,0 +1,{n} @@\n"),
    };
    for line in text.split_inclusive('\n') {
        unified.push('+');
        unified.push_str(line);
    }
    if !text.ends_with('\n') {
        unified.push_str("\n\\ No newline at end of file\n");
    }
    if !fits(&unified, *budget) {
        return FileDiff::new(path, LARGE);
    }
    *budget -= json_len(&unified);
    FileDiff {
        path: path.into(),
        previous: None,
        unified,
        blob: None,
        head: None,
    }
}
