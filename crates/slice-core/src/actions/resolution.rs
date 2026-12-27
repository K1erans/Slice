//! Render the working file's conflict markers without regenerating the merge.
//! Unsupported marker styles and binary files require explicit external resolution.

use super::{Result, git};
use crate::{ConflictFile, ConflictHunk, Resolution};
use std::{
    fs,
    io::{ErrorKind, Read, Write},
    path::{Component, Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

pub fn conflict(root: &Path, name: &str) -> ConflictFile {
    let hunks = checked_path(root, name)
        .and_then(|path| read_text(&path))
        .and_then(|text| parse(&text, None).map(|(hunks, _)| hunks))
        .unwrap_or_default();
    ConflictFile {
        path: name.into(),
        hunks,
    }
}

fn checked_path(root: &Path, name: &str) -> Result<PathBuf> {
    let mut path = root.to_owned();
    for part in Path::new(name).components() {
        let Component::Normal(part) = part else {
            return Err("Invalid conflict path.".into());
        };
        path.push(part);
        if path.is_symlink() {
            return Err("Resolve symlinks with Git, then refresh.".into());
        }
    }
    Ok(path)
}

fn read_text(path: &Path) -> Result<String> {
    let meta = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    if !meta.is_file() || meta.len() > 256 * 1024 {
        return Err("Resolve this file externally.".into());
    }
    let text = fs::read_to_string(path).map_err(|e| e.to_string())?;
    if text.contains('\0') || text.lines().count() > 4000 {
        return Err("Resolve this file externally.".into());
    }
    Ok(text)
}

const CHANGED: &str = "The conflict changed. Refresh and review the file again.";

fn parse(text: &str, choices: Option<&[ConflictHunk]>) -> Result<(Vec<ConflictHunk>, String)> {
    let mut lines = text.split_inclusive('\n').enumerate();
    let mut output = String::new();
    let mut hunks = Vec::new();
    while let Some((line, raw)) = lines.next() {
        if !raw.starts_with("<<<<<<< ") {
            if leftover(raw.as_bytes()) {
                return Err(CHANGED.into());
            }
            output.push_str(raw);
            continue;
        }
        let mut side = |end: fn(&str) -> bool| -> Result<String> {
            let mut body = String::new();
            for (_, part) in lines.by_ref() {
                if end(part) {
                    return Ok(body);
                }
                if marker(part) {
                    break;
                }
                body.push_str(part);
            }
            Err(CHANGED.into())
        };
        let ours = side(|s| s.trim_end_matches(['\r', '\n']) == "=======")?;
        let theirs = side(|s| s.starts_with(">>>>>>> "))?;
        let line = line as u32 + 1;
        if let Some(choices) = choices {
            let h = choices.get(hunks.len()).ok_or(CHANGED)?;
            if h.line != line || h.ours != ours || h.theirs != theirs {
                return Err(CHANGED.into());
            }
            match h
                .resolution
                .ok_or("Choose a side for each conflict before staging.")?
            {
                Resolution::Ours | Resolution::Manual => output.push_str(&ours),
                Resolution::Theirs => output.push_str(&theirs),
                Resolution::Both => {
                    output.push_str(&ours);
                    output.push_str(&theirs);
                }
            }
        }
        hunks.push(ConflictHunk {
            line,
            ours,
            theirs,
            resolution: None,
        });
    }
    if choices.is_some_and(|c| c.len() != hunks.len()) {
        return Err(CHANGED.into());
    }
    Ok((hunks, output))
}

/// Whether a line outside a hunk is a marker someone still has to remove. A bare `=======` isn't:
/// Markdown and reStructuredText underline headings with it. Matches 7-character markers with or
/// without a label, as well as longer markers (`conflict-marker-size > 7`).
fn leftover(line: &[u8]) -> bool {
    [&b"<<<<<<<"[..], b"|||||||", b">>>>>>>"]
        .iter()
        .any(|m| line.starts_with(m))
}

/// Whether the file at `path` still has conflict markers, whatever its size or encoding. Streams
/// in fixed-size chunks so arbitrarily large files without newlines use bounded memory. A deleted
/// file has none.
fn has_leftovers(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => {}
        Ok(_) => return Ok(false),
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e.to_string()),
    }
    let mut file = fs::File::open(path).map_err(|e| e.to_string())?;
    let mut buf = [0u8; 8192];
    let mut prefix = [0u8; 7];
    let mut prefix_len = 0;
    let mut at_start = true;
    loop {
        let n = file.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        for &b in &buf[..n] {
            if b == b'\n' {
                prefix_len = 0;
                at_start = true;
            } else if at_start {
                prefix[prefix_len] = b;
                prefix_len += 1;
                if prefix_len == prefix.len() {
                    if leftover(&prefix) {
                        return Ok(true);
                    }
                    at_start = false;
                }
            }
        }
    }
    Ok(false)
}

/// Whether a line inside a hunk looks like any marker. Strict: a hunk that can't be read for certain
/// has to be resolved outside Slice.
fn marker(s: &str) -> bool {
    ["<<<<<<<", "|||||||", "=======", ">>>>>>>"]
        .iter()
        .any(|m| s.starts_with(m))
}

pub(super) fn stage(root: &Path, file: &ConflictFile) -> Result<()> {
    let path = checked_path(root, &file.path)?;
    let entries = git(root, &["ls-files", "--unmerged", "-z", "--", &file.path])?;
    if entries.is_empty()
        || !entries.split_terminator('\0').all(|e| {
            e.split_once('\t')
                .is_some_and(|(meta, name)| name == file.path && meta.starts_with("100"))
        })
        || path.is_dir()
    {
        return Err("Review this conflict with Git, then refresh.".into());
    }
    let stage = || git(root, &["add", "-A", "--", &file.path]).map(|_| ());
    if file.hunks.is_empty() {
        if has_leftovers(&path)? {
            return Err("Resolve the remaining markers outside Slice, then refresh.".into());
        }
        return stage();
    }
    let original = read_text(&path)?;
    let (_, resolved) = parse(&original, Some(&file.hunks))?;
    replace(&path, &original, &resolved)?;
    if let Err(error) = stage() {
        replace(&path, &resolved, &original)?;
        return Err(error);
    }
    Ok(())
}

fn temp_path(path: &Path) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(format!(
        ".slice-{}-{}.tmp",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    path.with_file_name(name)
}

// Never truncate the user's file in place or replace an intervening edit.
fn replace(path: &Path, expected: &str, replacement: &str) -> Result<()> {
    let temp = temp_path(path);
    let mut file = fs::File::create_new(&temp).map_err(|e| e.to_string())?;
    let mut write = || -> Result<()> {
        let permissions = fs::metadata(path).map_err(|e| e.to_string())?.permissions();
        file.set_permissions(permissions)
            .map_err(|e| e.to_string())?;
        file.write_all(replacement.as_bytes())
            .map_err(|e| e.to_string())?;
        file.sync_all().map_err(|e| e.to_string())?;
        if read_text(path)? != expected {
            return Err(CHANGED.into());
        }
        fs::rename(&temp, path).map_err(|e| e.to_string())
    };
    let result = write();
    if result.is_err() {
        let _ = fs::remove_file(temp);
    }
    result
}
