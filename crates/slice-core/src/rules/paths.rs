//! What-changed and label conditions added for merge rules (AM-06, AM-07). Each decides whether a rule applies.

use super::condition::{Check, Id};
use super::glob::{glob, glob_ignoring_case};
use super::snapshot::Snapshot;
use super::words::{files_unknown, has_label, or_list, plural};

/// Skips when the pull request carries `label` (case-insensitive, trimmed).
pub(super) fn label_absent(label: &str, snap: &Snapshot) -> Check {
    let want = label.trim();
    if has_label(snap, want) {
        Check::Skips(format!("Has label {want}"))
    } else {
        Check::Holds(format!("No label {want}"))
    }
}

/// Skips unless every changed path, and every old path of a renamed file, matches one of `globs`.
pub(super) fn only_touches(globs: &[String], snap: &Snapshot) -> Check {
    let Some(mut paths) = touched(snap) else {
        return files_unknown(Id::OnlyTouches, snap);
    };
    match paths.find(|path| !globs.iter().any(|g| glob(g, path))) {
        Some(path) => Check::Skips(format!("Touches {path}")),
        None => Check::Holds(format!("Only touches {}", or_list(globs))),
    }
}

/// Skips when any changed path, or old path of a renamed file, matches one of `globs`, ignoring case: a capitalised
/// `src/Auth/` must not slip past `src/auth/**`.
pub(super) fn never_touches(globs: &[String], snap: &Snapshot) -> Check {
    let Some(mut paths) = touched(snap) else {
        return files_unknown(Id::NeverTouches, snap);
    };
    let hit = paths.find_map(|path| {
        globs
            .iter()
            .find(|g| glob_ignoring_case(g, path))
            .map(|g| (path, g))
    });
    match hit {
        Some((path, g)) => Check::Skips(format!("Touches {path} ({})", g.trim())),
        None => Check::Holds(format!("Touches nothing in {}", or_list(globs))),
    }
}

/// Skips when more than `n` files changed, noise files included: a file named like a bundle can hold any code.
pub(super) fn files_at_most(n: usize, snap: &Snapshot) -> Check {
    let Some(files) = snap.files.as_deref() else {
        return files_unknown(Id::FilesAtMost, snap);
    };
    let count = files.len();
    let files = plural(count, "file");
    if count <= n {
        Check::Holds(format!("{files}, at most {n}"))
    } else {
        Check::Skips(format!("{files}, more than {n}"))
    }
}

/// Every changed path, noise included, then every old path of a renamed file. `None`: files not read yet.
pub(super) fn touched(snap: &Snapshot) -> Option<impl Iterator<Item = &str>> {
    let files = snap.files.as_deref()?;
    Some(
        files
            .iter()
            .map(|f| f.path.as_str())
            .chain(snap.moved_from.iter().map(String::as_str)),
    )
}

#[cfg(test)]
mod tests;
