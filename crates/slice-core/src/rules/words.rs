//! Small helpers every condition's reason lines share: logins, lists, counts and labels as people read them.

use super::condition::{Check, Id};
use super::doors::DoorKind;
use super::snapshot::Snapshot;
use super::verdict::Reason;

/// GitHub logins compare trimmed and case-insensitive.
pub(super) fn same_login(a: &str, b: &str) -> bool {
    a.trim().to_lowercase() == b.trim().to_lowercase()
}

/// The pull request carries `name` (both trimmed, case-insensitive).
pub(super) fn has_label(snap: &Snapshot, name: &str) -> bool {
    let want = name.trim().to_lowercase();
    snap.labels.iter().any(|l| l.trim().to_lowercase() == want)
}

/// "a", "a or b", "a, b or c", each trimmed.
pub(super) fn or_list(items: &[String]) -> String {
    joined(items, "or")
}

/// "a", "a and b", "a, b and c", each trimmed.
pub(super) fn and_list(items: &[String]) -> String {
    joined(items, "and")
}

/// `items`, each trimmed, the last two joined with `word` and the rest with commas. Empty for none.
fn joined(items: &[String], word: &str) -> String {
    let items: Vec<&str> = items.iter().map(|s| s.trim()).collect();
    match items.split_last() {
        None => String::new(),
        Some((last, [])) => (*last).to_owned(),
        Some((last, rest)) => format!("{} {word} {last}", rest.join(", ")),
    }
}

/// "1 file", "3 files".
pub(super) fn plural(n: usize, one: &str) -> String {
    format!("{n} {}", noun(n, one))
}

/// "thread" / "threads".
pub(super) fn noun(n: usize, one: &str) -> String {
    if n == 1 {
        one.to_owned()
    } else {
        format!("{one}s")
    }
}

/// "one-way" / "two-way".
pub(super) fn door_kind(d: DoorKind) -> String {
    d.label().to_lowercase()
}

/// The changed files (paths, counts, risk tier) aren't known: Blocked when there are too many to read, so they never
/// will be; Waiting otherwise.
pub(super) fn files_unknown(id: Id, snap: &Snapshot) -> Check {
    Check::Unmet(files_unknown_reason(id, snap))
}

/// [`files_unknown`]'s reason.
pub(super) fn files_unknown_reason(id: Id, snap: &Snapshot) -> Reason {
    if snap.too_many_files {
        Reason::blocked(id, "", "Too many changed files to read")
    } else {
        Reason::waiting(id, "", "Changed files not read yet")
    }
}
