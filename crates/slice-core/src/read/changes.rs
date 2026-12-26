use super::{Stamps, patches};
use crate::{Entry, Result, git};
use crate::{FileDiff, FileStatus};
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::Read,
    path::Path,
};

pub(super) struct Status {
    pub head: String,
    pub branch: String,
    pub detached: bool,
    pub entries: Vec<Entry>,
    pub unreadable: HashSet<String>,
}

pub(super) fn status(root: &Path, stamp: &mut Stamps) -> Result<Status> {
    // Porcelain v2 carries the full index OID and mode for each changed path.
    // The worktree side has no OID, so digest its actual bytes separately.
    let status = git(
        root,
        &[
            "status",
            "--porcelain=v2",
            "-z",
            "--branch",
            "--untracked-files=all",
            "--find-renames",
            "--ignore-submodules=none",
        ],
    )?;
    for record in status.split_terminator('\0') {
        if record.starts_with("# branch.ab ") {
            stamp.update_remote(record.as_bytes()).update_remote(&[0]);
        } else {
            stamp.update(record.as_bytes()).update(&[0]);
        }
    }
    let mut records = status.split_terminator('\0');
    let (mut head, mut branch) = (None, None);
    let mut entries: Vec<Entry> = Vec::new();
    let mut tracked = HashMap::new();
    let mut unreadable = HashSet::new();
    let mut budget = patches::TOTAL_BYTES;
    while let Some(record) = records.next() {
        if let Some(id) = record.strip_prefix("# branch.oid ") {
            head = Some(if id == "(initial)" { "" } else { id });
        } else if let Some(name) = record.strip_prefix("# branch.head ") {
            branch = Some(name);
        } else if let Some(path) = record.strip_prefix("? ") {
            let (content, denied) = digest_worktree_file(root, path, stamp, budget)?;
            if denied {
                unreadable.insert(path.to_owned());
            }
            let diff = patches::added(path, content, &mut budget);
            // A staged deletion followed by recreating the file is reported
            // as two records but names just one path in the UI.
            if let Some(&i) = tracked.get(path) {
                let entry: &mut Entry = &mut entries[i];
                entry.unstaged = Some(diff);
            } else {
                entries.push(Entry {
                    path: path.into(),
                    status: FileStatus::Added,
                    staged: None,
                    unstaged: Some(diff),
                    original: None,
                    conflict: false,
                });
            }
        } else if !record.starts_with("# ") {
            let count = match record.as_bytes().first() {
                Some(b'1') => 9,
                Some(b'2') => 10,
                Some(b'u') => 11,
                _ => return Err("Unexpected Git status record.".into()),
            };
            let fields: Vec<_> = record.splitn(count, ' ').collect();
            let path = *fields.get(count - 1).ok_or("Missing Git status path.")?;
            let [index, work] = *fields[1].as_bytes() else {
                return Err("Invalid file status.".into());
            };
            let conflict = fields[0] == "u";
            let original = match fields[0] {
                "2" => Some(records.next().ok_or("Missing original Git path.")?.into()),
                _ => None,
            };
            let status = match if index == b'.' { work } else { index } {
                b'A' | b'C' => FileStatus::Added,
                b'D' => FileStatus::Deleted,
                b'R' => FileStatus::Renamed,
                _ => FileStatus::Modified,
            };
            let mut denied = false;
            if conflict || !matches!(work, b'.' | b'D') {
                denied = digest_worktree_file(root, path, stamp, 0)?.1;
                if denied {
                    unreadable.insert(path.to_owned());
                }
            }
            let placeholder = |unstaged: bool| {
                FileDiff::new(
                    path,
                    if conflict {
                        "Resolve this conflict in the conflicts view."
                    } else if unstaged && denied {
                        "Preview unavailable for this file."
                    } else {
                        "No text changes to display."
                    },
                )
            };
            tracked.insert(path, entries.len());
            entries.push(Entry {
                path: path.into(),
                status,
                original,
                conflict,
                staged: (!conflict && index != b'.').then(|| placeholder(false)),
                unstaged: (conflict || work != b'.').then(|| placeholder(true)),
            });
        }
    }
    let head = head.ok_or("Missing HEAD information.")?;
    let name = branch.ok_or("Missing branch information.")?;
    let detached = name == "(detached)";
    let branch = if detached {
        format!("Detached at {}", &head[..head.len().min(7)])
    } else {
        name.into()
    };
    Ok(Status {
        head: head.into(),
        branch,
        detached,
        entries,
        unreadable,
    })
}

// Never follow symlinks or open FIFOs. Large files still participate in the
// freshness check, even when no patch can be displayed.
pub(super) fn digest_file(
    root: &Path,
    path: &str,
    stamp: &mut Stamps,
    budget: usize,
) -> Result<Option<Vec<u8>>> {
    Ok(digest_entry(root, path, stamp, budget, false)?.0.map(|(bytes, _)| bytes))
}

/// What was read of a file, and whether it was cut there.
pub(super) type Content = (Vec<u8>, bool);

// Worktree entries that this user cannot read (such as files a container wrote as root)
// still participate in the freshness check by size and timestamps instead of blocking load.
fn digest_worktree_file(
    root: &Path,
    path: &str,
    stamp: &mut Stamps,
    budget: usize,
) -> Result<(Option<Content>, bool)> {
    digest_entry(root, path, stamp, budget, true)
}

fn digest_entry(
    root: &Path,
    path: &str,
    stamp: &mut Stamps,
    budget: usize,
    allow_unreadable: bool,
) -> Result<(Option<Content>, bool)> {
    let file = root.join(path);
    let error = |e| format!("Cannot inspect {path}. {e}");
    let metadata = match fs::symlink_metadata(&file) {
        Ok(metadata) => metadata,
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) =>
        {
            stamp.update(b"missing");
            return Ok((None, false));
        }
        Err(e) => return Err(error(e)),
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        stamp.update(&metadata.permissions().mode().to_le_bytes());
    }
    if metadata.is_symlink() {
        let link = fs::read_link(&file).map_err(error)?;
        let bytes = link.as_os_str().as_encoded_bytes();
        stamp.update(blake3::hash(bytes).as_bytes());
        return Ok((Some((bytes.to_owned(), false)), false));
    }
    if !metadata.is_file() {
        stamp.update(b"non-regular");
        return Ok((None, false));
    }
    let mut reader = match fs::File::open(file) {
        Ok(reader) => {
            // BLAKE3 hashes 64 KiB pieces much faster than the 8 KiB that `copy` reads by itself.
            // Smaller files go without: with musl, allocating a buffer can cost more than it saves.
            let large = metadata.len() > patches::FILE_BYTES as u64;
            std::io::BufReader::with_capacity(if large { 64 * 1024 } else { 0 }, reader)
        }
        Err(e) if allow_unreadable && e.kind() == std::io::ErrorKind::PermissionDenied => {
            let modified = metadata.modified().map_err(error)?;
            stamp.update(format!("unreadable {} {modified:?}", metadata.len()).as_bytes());
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                stamp.update(&metadata.ctime().to_le_bytes());
                stamp.update(&metadata.ctime_nsec().to_le_bytes());
            }
            return Ok((None, true));
        }
        Err(e) => return Err(error(e)),
    };
    let mut digest = blake3::Hasher::new();
    let mut bytes = Vec::new();
    if budget != 0 {
        reader
            .by_ref()
            .take(patches::FILE_BYTES.min(budget) as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(error)?;
        digest.update(&bytes);
    }
    let cut = std::io::copy(&mut reader, &mut digest).map_err(error)? > 0;
    stamp.update(digest.finalize().as_bytes());
    Ok(((budget != 0).then_some((bytes, cut)), false))
}
