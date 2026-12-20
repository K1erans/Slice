//! Named checks (AM-09) and trusted Slice door statuses (AM-10). Each judges: Waiting or Blocked.

use super::condition::{Check, Id};
use super::doors::{self, DoorKind};
use super::snapshot::{CheckKind, CheckState, CommitCheck, Snapshot};
use super::verdict::{Reason, Severity};
use super::words::{and_list, door_kind, same_login};

/// The `Slice / door` status's context.
pub const DOOR_STATUS: &str = "Slice / door";

/// Each name passed on the head. Pending: Waiting. Failed, cancelled or missing: Blocked.
pub(super) fn checks_passed(names: &[String], snap: &Snapshot) -> Check {
    let mut wanted: Vec<String> = Vec::new();
    for name in names {
        let name = name.trim();
        if !wanted.iter().any(|w| w == name) {
            wanted.push(name.to_owned());
        }
    }
    let results = results_on_head(snap);
    let mut unmet: Vec<Reason> = wanted
        .iter()
        .filter_map(|name| match results.iter().find(|r| r.name == name) {
            Some(result) => unmet(Id::ChecksPassed, result),
            None => Some(Reason::blocked(
                Id::ChecksPassed,
                name,
                format!("{name} hasn't reported on the head"),
            )),
        })
        .collect();
    // Stable: Blocked ones first, each group in the rule's order.
    unmet.sort_by_key(|r| r.severity != Severity::Blocked);
    let Some((first, rest)) = unmet.split_first() else {
        return Check::Holds(match wanted.len() {
            0 => "No checks named".into(),
            1..=3 => format!("{} passed", and_list(&wanted)),
            n => format!("{n} checks passed"),
        });
    };
    let text = if rest.len() <= 2 {
        unmet
            .iter()
            .map(|r| r.text.as_str())
            .collect::<Vec<_>>()
            .join("; ")
    } else {
        format!(
            "{}, and {} more checks haven't passed",
            first.text,
            rest.len()
        )
    };
    Check::Unmet(Reason {
        text,
        ..first.clone()
    })
}

/// The newest trusted `Slice / door` status on the head says two-way.
pub(super) fn two_way_doors_only(snap: &Snapshot, trusted: &[String]) -> Check {
    let id = Id::TwoWayDoorsOnly;
    match door_status(snap, trusted, id) {
        Err(reason) => Check::Unmet(reason),
        Ok((DoorKind::TwoWay, _)) => Check::Holds("Slice assessed a two-way door".into()),
        Ok((DoorKind::OneWay, said)) => {
            Check::Unmet(Reason::blocked(id, said, "Slice assessed a one-way door"))
        }
    }
}

/// The body's declared door matches the newest trusted `Slice / door` status on the head.
pub(super) fn declared_door_matches(snap: &Snapshot, trusted: &[String]) -> Check {
    let id = Id::DeclaredDoorMatches;
    let Some(declared) = doors::declared(&snap.body) else {
        return Check::Unmet(Reason::blocked(id, "", "The description declares no door"));
    };
    match door_status(snap, trusted, id) {
        Err(reason) => Check::Unmet(reason),
        Ok((assessed, _)) if assessed == declared => Check::Holds(format!(
            "Declares a {} door, as Slice assessed",
            door_kind(declared)
        )),
        Ok((assessed, said)) => Check::Unmet(Reason::blocked(
            id,
            said,
            format!(
                "Declares a {} door, Slice assessed {}",
                door_kind(declared),
                door_kind(assessed)
            ),
        )),
    }
}

/// One check name's result on the head.
pub(super) struct CheckResult<'a> {
    /// The name, trimmed.
    pub name: &'a str,
    /// The worst of the newest result in each group reporting this name: each check suite's runs, and the statuses.
    pub state: CheckState,
    /// Branch protection requires either of them.
    pub required: bool,
}

/// Each name reported on the head, in the order names first appear. Results group by kind, name and check suite
/// ([`CommitCheck::suite`]); the last of a group in snapshot order (oldest first) counts, so a re-run replaces the run
/// before it. A name reported by several groups (two workflows' `test` jobs, another App's run, a status) takes the
/// worst: failed over cancelled over pending over passed, so a passing run never hides a failed one.
pub(super) fn results_on_head(snap: &Snapshot) -> Vec<CheckResult<'_>> {
    let mut newest: Vec<&CommitCheck> = Vec::new();
    for c in on_head(snap) {
        match newest
            .iter_mut()
            .find(|n| n.kind == c.kind && n.suite == c.suite && n.name.trim() == c.name.trim())
        {
            Some(n) => *n = c,
            None => newest.push(c),
        }
    }
    let mut results: Vec<CheckResult> = Vec::new();
    for c in newest {
        let name = c.name.trim();
        match results.iter_mut().find(|r| r.name == name) {
            Some(r) => {
                r.required |= c.required;
                if badness(c.state) > badness(r.state) {
                    r.state = c.state;
                }
            }
            None => results.push(CheckResult {
                name,
                state: c.state,
                required: c.required,
            }),
        }
    }
    results
}

/// Higher is worse. Failed before cancelled when both are reported: the failure says more.
fn badness(state: CheckState) -> u8 {
    match state {
        CheckState::Passed => 0,
        CheckState::Pending => 1,
        CheckState::Cancelled => 2,
        CheckState::Failed => 3,
    }
}

/// Why `result` isn't a pass, as `id`: Waiting while pending, Blocked when failed or cancelled.
pub(super) fn unmet(id: Id, result: &CheckResult) -> Option<Reason> {
    let name = result.name;
    match result.state {
        CheckState::Passed => None,
        CheckState::Pending => Some(Reason::waiting(
            id,
            name,
            format!("{name} is still running"),
        )),
        CheckState::Failed => Some(Reason::blocked(id, name, format!("{name} failed"))),
        CheckState::Cancelled => Some(Reason::blocked(id, name, format!("{name} was cancelled"))),
    }
}

/// Check runs and statuses reported on the head, oldest first.
fn on_head(snap: &Snapshot) -> impl DoubleEndedIterator<Item = &CommitCheck> {
    snap.checks.iter().filter(|c| snap.is_head(&c.commit))
}

/// The door the newest trusted `Slice / door` status on the head says, and its description (trimmed). Waiting when
/// there is none yet or only untrusted ones; Blocked when the trusted one doesn't say a door.
fn door_status<'a>(
    snap: &'a Snapshot,
    trusted: &[String],
    id: Id,
) -> Result<(DoorKind, &'a str), Reason> {
    let statuses: Vec<&CommitCheck> = on_head(snap)
        .filter(|c| c.kind == CheckKind::Status && c.name.trim() == DOOR_STATUS)
        .collect();
    let is_trusted = |c: &&&CommitCheck| {
        c.poster
            .as_ref()
            .is_some_and(|p| p.maintainer || trusted.iter().any(|t| same_login(t, &p.login)))
    };
    let Some(status) = statuses.iter().rev().find(is_trusted) else {
        return Err(match statuses.last().map(|c| c.poster.as_ref()) {
            None => Reason::waiting(id, "", format!("No {DOOR_STATUS} status on the head yet")),
            Some(None) => Reason::waiting(
                id,
                "",
                format!("{DOOR_STATUS} was posted by an unknown account, which isn't trusted"),
            ),
            Some(Some(poster)) => {
                let login = poster.login.trim();
                Reason::waiting(
                    id,
                    login,
                    format!("{DOOR_STATUS} was posted by {login}, who isn't trusted"),
                )
            }
        });
    };
    let said = status.description.trim();
    match doors::kind(said) {
        Some(door) => Ok((door, said)),
        None => Err(Reason::blocked(
            id,
            said,
            format!("{DOOR_STATUS} says \"{said}\", which isn't a door"),
        )),
    }
}

#[cfg(test)]
mod tests;
