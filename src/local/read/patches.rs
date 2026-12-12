//! One Git invocation per set of changes. The NUL-delimited raw records
//! identify paths in patch order, independent of quoting and prefix settings.
use crate::local::{Entry, Result, actions, command, run};
use crate::state::FileDiff;
use std::{collections::HashMap, path::Path};

pub(super) const FILE_BYTES: usize = 512 * 1024;
pub(super) const TOTAL_BYTES: usize = 4 * 1024 * 1024;
const LARGE: &str = "Patch exceeds the preview limit. Inspect this change in Git.";
const BINARY: &str = "Binary or non-UTF-8 file. No text preview.";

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
pub fn branch_patch(target: &crate::local::Target, base: &str) -> Result<Vec<FileDiff>> {
    if &super::target(&target.root)? != target {
        return Err("The checkout changed. Refresh the repository to review it.".into());
    }
    read(
        &target.root,
        &["diff", "--merge-base"],
        &[base, &target.head, "--"],
    )
}

pub(super) fn stash(root: &Path, index: usize) -> Result<Vec<FileDiff>> {
    read(
        root,
        &["stash", "show", "--include-untracked"],
        &[&format!("stash@{{{index}}}")],
    )
}

pub(super) fn load_changes(root: &Path, changes: &mut [Entry]) -> Result<()> {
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
    if by_path.values().any(|e| e.unstaged.is_some()) {
        for diff in read(root, &["diff", "--ours", "--diff-filter=u"], &["--"])? {
            let entry = by_path
                .get_mut(&diff.path)
                .ok_or("The worktree changed. Refresh to try again.")?;
            entry.unstaged = Some(diff);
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
    let text = String::from_utf8_lossy(text);
    let mut patches = text
        .strip_prefix("diff --git ")
        .unwrap_or(&text)
        .split("\ndiff --git ");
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
                format!("{}\n{}", hunks(section), hunks(next))
            } else if status.starts_with('R') && !section.contains("\n@@ ") {
                format!("Renamed from {first}")
            } else {
                hunks(section).into()
            }
        };
        if unified.contains('\0')
            || (matches!(text, std::borrow::Cow::Owned(_))
                && unified.contains(char::REPLACEMENT_CHARACTER))
        {
            unified = BINARY.into();
        } else if !fits(&unified, budget) {
            unified = LARGE.into();
        } else {
            budget -= unified.len();
        }
        files.push(FileDiff {
            path: path.into(),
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

fn hunks(section: &str) -> &str {
    if let Some(start) = section.find("\n@@ ") {
        &section[start + 1..]
    } else if section.contains("\nBinary files ") || section.contains("\nGIT binary patch") {
        BINARY
    } else if let Some(start) = section.find("\nold mode ") {
        section[start + 1..].trim_end()
    } else {
        "No text changes to display."
    }
}

fn fits(text: &str, budget: usize) -> bool {
    text.len() <= FILE_BYTES.min(budget)
        && text.lines().take(5001).count() <= 5000
        && text.lines().all(|line| line.len() <= 16 * 1024)
}

pub(super) fn added(path: &str, bytes: Option<&[u8]>, budget: &mut usize) -> FileDiff {
    let Some(bytes) = bytes else {
        return FileDiff::new(path, "Preview unavailable for this file.");
    };
    let Ok(text) = std::str::from_utf8(bytes) else {
        return FileDiff::new(path, BINARY);
    };
    if text.contains('\0') {
        return FileDiff::new(path, BINARY);
    }
    if text.is_empty() {
        return FileDiff::new(path, "Empty file.");
    }
    if !fits(text, *budget) {
        return FileDiff::new(path, LARGE);
    }
    let mut unified = format!("@@ -0,0 +1,{} @@\n", text.lines().count());
    for line in text.split_inclusive('\n') {
        unified.push('+');
        unified.push_str(line);
    }
    if !text.ends_with('\n') {
        unified.push_str("\n\\ No newline at end of file\n");
    }
    *budget = budget.saturating_sub(unified.len());
    FileDiff {
        path: path.into(),
        unified,
        blob: None,
        head: None,
    }
}
