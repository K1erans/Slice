//! Review conditions (AM-08) and the viewer's own progress (personal Ask me rules). Each judges: Waiting or Blocked.

use super::condition::{Check, Id, Mode};
use super::snapshot::{Review, ReviewState, Snapshot};
use super::verdict::Reason;
use super::words::{and_list, noun, or_list, plural, same_login};

/// At least `n` approvals, counted as `mode` counts them. Never Skips. Used for a rule's `approvals` field.
pub(super) fn approvals(n: u32, snap: &Snapshot, mode: Mode) -> Check {
    if n == 0 {
        return Check::Holds("No approvals needed".into());
    }
    let counted = Approvals::of(snap, mode);
    let of_head = match mode {
        Mode::Automatic => " of the head",
        Mode::Ask => "",
    };
    let have = counted.approvers.len();
    let n = usize::try_from(n).unwrap_or(usize::MAX);
    if have >= n {
        return Check::Holds(format!("{}{of_head}", plural(have, "approval")));
    }
    let (evidence, older) = older_note(&counted.older);
    Check::Unmet(Reason::blocked(
        Id::Approvals,
        evidence,
        format!("{have} of {}{of_head}{older}", plural(n, "approval")),
    ))
}

/// One of `logins` approved, counted as `mode` counts approvals.
pub(super) fn approved_by(logins: &[String], snap: &Snapshot, mode: Mode) -> Check {
    if logins.iter().all(|l| l.trim().is_empty()) {
        return Check::Unmet(Reason::blocked(
            Id::ApprovedBy,
            "",
            "No approvers are listed",
        ));
    }
    let listed = |login: &str| logins.iter().any(|l| same_login(l, login));
    let counted = Approvals::of(snap, mode);
    if let Some(who) = counted.approvers.iter().find(|l| listed(l)) {
        return Check::Holds(format!("Approved by {who}"));
    }
    let older: Vec<&str> = counted.older.into_iter().filter(|l| listed(l)).collect();
    let (evidence, older) = older_note(&older);
    Check::Unmet(Reason::blocked(
        Id::ApprovedBy,
        evidence,
        format!("Needs an approval from {}{older}", or_list(logins)),
    ))
}

/// No review thread is unresolved. Waiting until the threads are read.
pub(super) fn no_unresolved_threads(snap: &Snapshot) -> Check {
    match snap.unresolved_threads {
        None => Check::Unmet(Reason::waiting(
            Id::NoUnresolvedThreads,
            "",
            "Review threads not read yet",
        )),
        Some(0) => Check::Holds("No unresolved review threads".into()),
        Some(n) => Check::Unmet(Reason::blocked(
            Id::NoUnresolvedThreads,
            n.to_string(),
            format!("{} unresolved review {}", n, noun(n, "thread")),
        )),
    }
}

/// The viewer marked every changed file viewed. Waiting until that is known.
pub(super) fn all_files_reviewed(snap: &Snapshot) -> Check {
    match snap.viewer.as_ref().and_then(|v| v.unread_files) {
        None => Check::Unmet(Reason::waiting(
            Id::AllFilesReviewed,
            "",
            "Your viewed files not read yet",
        )),
        Some(0) => Check::Holds("You viewed every file".into()),
        Some(n) => Check::Unmet(Reason::blocked(
            Id::AllFilesReviewed,
            n.to_string(),
            format!("{} unread", plural(n, "file")),
        )),
    }
}

/// The viewer has no drafted, unpublished review comments. Waiting until that is known.
pub(super) fn no_unpublished_comments(snap: &Snapshot) -> Check {
    match snap.viewer.as_ref().and_then(|v| v.unpublished_comments) {
        None => Check::Unmet(Reason::waiting(
            Id::NoUnpublishedComments,
            "",
            "Your drafted comments not read yet",
        )),
        Some(0) => Check::Holds("No unpublished comments".into()),
        Some(n) => Check::Unmet(Reason::blocked(
            Id::NoUnpublishedComments,
            n.to_string(),
            format!("{} unpublished {}", n, noun(n, "comment")),
        )),
    }
}

/// Per reviewer, in order of their first review: their login as first spelled (trimmed) and their latest Approved,
/// ChangesRequested or Dismissed review. Commented reviews change nothing; the author's own never count.
pub(super) fn latest_reviews(snap: &Snapshot) -> Vec<(&str, &Review)> {
    let mut latest: Vec<(&str, &Review)> = Vec::new();
    for review in &snap.reviews {
        let login = review.author.trim();
        if review.state == ReviewState::Commented || same_login(login, &snap.author) {
            continue;
        }
        match latest.iter_mut().find(|(l, _)| same_login(l, login)) {
            Some(slot) => slot.1 = review,
            None => latest.push((login, review)),
        }
    }
    latest
}

/// Whose approvals count, and who approved only an older commit (automatic mode).
struct Approvals<'a> {
    /// Logins as the reviewer spelled them (trimmed), in order of their first review.
    approvers: Vec<&'a str>,
    /// Logins whose latest review approved a commit other than the head. Always empty in Ask mode.
    older: Vec<&'a str>,
}

impl<'a> Approvals<'a> {
    /// Each reviewer whose latest review approved, if they can write (GitHub counts no one else's): on the head in
    /// automatic mode; any commit in Ask mode, even one force-pushed away (GitHub returns no commit then, and still
    /// counts the approval until it's dismissed).
    fn of(snap: &'a Snapshot, mode: Mode) -> Self {
        let mut out = Approvals {
            approvers: Vec::new(),
            older: Vec::new(),
        };
        for (login, review) in latest_reviews(snap) {
            if review.state != ReviewState::Approved || !review.can_write {
                continue;
            }
            if mode == Mode::Ask || snap.is_head(&review.commit) {
                out.approvers.push(login);
            } else {
                out.older.push(login);
            }
        }
        out
    }
}

/// The first login as evidence, and ": sam and ana approved an older commit". Both empty when none.
fn older_note(older: &[&str]) -> (String, String) {
    match older.first() {
        None => (String::new(), String::new()),
        Some(first) => {
            let names: Vec<String> = older.iter().map(|l| l.to_string()).collect();
            (
                first.to_string(),
                format!(": {} approved an older commit", and_list(&names)),
            )
        }
    }
}

#[cfg(test)]
mod tests;
