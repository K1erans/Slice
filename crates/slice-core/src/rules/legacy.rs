//! The checks of Automations' own conditions, moved from the app unchanged: same meaning, same words. Each decides
//! whether a rule applies.

use super::condition::{Authors, Check, Id};
use super::doors::{self, DoorKind, overall};
use super::glob::glob;
use super::paths::touched;
use super::risk::{self, Tier};
use super::snapshot::{PrState, Snapshot};
use super::verdict::Reason;
use super::words::{door_kind, files_unknown, has_label, or_list, plural, same_login};

/// Holds with `yes` when `ok`, else Skips with `no`.
fn holds(ok: bool, yes: String, no: String) -> Check {
    if ok {
        Check::Holds(yes)
    } else {
        Check::Skips(no)
    }
}

/// The author is the viewer, anyone, or one of a list.
pub(super) fn author(authors: &Authors, snap: &Snapshot) -> Check {
    match authors {
        Authors::Me => holds(
            same_login(
                &snap.author,
                snap.viewer.as_ref().map_or("", |v| v.login.as_str()),
            ),
            "Author is you".into(),
            format!("Author is {}, not you", snap.author),
        ),
        Authors::Anyone => Check::Holds("Any author".into()),
        Authors::List(names) => holds(
            names.iter().any(|n| same_login(n, &snap.author)),
            format!("Author is {}", snap.author),
            if names.is_empty() {
                format!("Author is {}, and no authors are listed", snap.author)
            } else {
                format!("Author is {}, not {}", snap.author, or_list(names))
            },
        ),
    }
}

/// The base branch matches `pattern`.
pub(super) fn base_branch(pattern: &str, snap: &Snapshot) -> Check {
    holds(
        glob(pattern, &snap.base),
        format!("Base branch matches {}", pattern.trim()),
        format!("Base branch is {}, not {}", snap.base, pattern.trim()),
    )
}

/// The head branch matches `pattern`.
pub(super) fn branch_pattern(pattern: &str, snap: &Snapshot) -> Check {
    let branch = snap.head_ref.as_str();
    holds(
        glob(pattern, branch),
        format!("Branch matches {}", pattern.trim()),
        format!("Branch is {branch}, not {}", pattern.trim()),
    )
}

/// A draft when `want`, else ready for review; never merged or closed.
pub(super) fn draft(want: bool, snap: &Snapshot) -> Check {
    match (want, snap.state) {
        (true, PrState::Draft) => Check::Holds("Draft".into()),
        (false, PrState::Open) => Check::Holds("Ready for review".into()),
        (true, PrState::Open) => Check::Skips("Ready for review, not a draft".into()),
        (false, PrState::Draft) => Check::Skips("Draft, not ready for review".into()),
        (_, PrState::Merged) => Check::Skips("Merged".into()),
        (_, PrState::Closed) => Check::Skips("Closed".into()),
    }
}

/// The pull request carries `label`.
pub(super) fn label(label: &str, snap: &Snapshot) -> Check {
    let want = label.trim();
    holds(
        has_label(snap, want),
        format!("Label {want}"),
        format!("No label {want}"),
    )
}

/// A changed path, or an old path of a renamed file, matches one of `patterns`.
pub(super) fn changed_paths(patterns: &[String], snap: &Snapshot) -> Check {
    let Some(mut paths) = touched(snap) else {
        return files_unknown(Id::ChangedPaths, snap);
    };
    match paths.find(|path| patterns.iter().any(|p| glob(p, path))) {
        Some(path) => Check::Holds(format!("Changes {path}")),
        None => Check::Skips(format!("No changed file matches {}", or_list(patterns))),
    }
}

/// Fewer than `limit` lines changed, lock files left out.
pub(super) fn size_under(limit: usize, snap: &Snapshot) -> Check {
    let Some(files) = snap.files.as_deref() else {
        return files_unknown(Id::SizeUnder, snap);
    };
    let (lines, _) = risk::size(files);
    holds(
        lines < limit,
        format!("Size {}, under {limit}", plural(lines, "line")),
        format!("Size {}, not under {limit}", plural(lines, "line")),
    )
}

/// The risk tier is one of `tiers`, with `sensitive` the review settings' sensitive globs, checked against renamed
/// files' old paths too.
pub(super) fn risk_tier(tiers: &[Tier], snap: &Snapshot, sensitive: &[String]) -> Check {
    let Some(files) = snap.files.as_deref() else {
        return files_unknown(Id::RiskTier, snap);
    };
    let tier = risk::tier_with_renames(files, &snap.moved_from, sensitive);
    let (lines, count) = risk::size(files);
    let said = format!(
        "Risk tier {} ({}, {})",
        tier.label().to_lowercase(),
        plural(lines, "line"),
        plural(count, "file")
    );
    let names: Vec<String> = tiers.iter().map(|t| t.label().to_lowercase()).collect();
    holds(
        tiers.contains(&tier),
        said.clone(),
        format!("{said}, not {}", or_list(&names)),
    )
}

/// The body declares `want` (`None`: no door).
pub(super) fn declared_door(want: Option<DoorKind>, snap: &Snapshot) -> Check {
    let declared = doors::declared(&snap.body);
    holds(
        declared == want,
        format!("Declares {}", door(declared)),
        format!(
            "Declares {}, not {}",
            door(declared),
            want.map_or("none".into(), |w| door(Some(w)))
        ),
    )
}

/// A guide for this head assessed a chapter one-way.
pub(super) fn any_one_way(snap: &Snapshot) -> Check {
    let Some(assessed) = snap.assessed.as_deref() else {
        return no_guide(Id::AnyOneWay);
    };
    holds(
        overall(assessed) == Some(DoorKind::OneWay),
        "A chapter is a one-way door".into(),
        "No chapter is a one-way door".into(),
    )
}

/// The declared door and the assessed door differ.
pub(super) fn doors_disagree(snap: &Snapshot) -> Check {
    let declared = doors::declared(&snap.body);
    let Some(assessed) = snap.assessed.as_deref() else {
        // Nothing declared can never disagree: no need to wait for a guide to say so.
        return match declared {
            None => Check::Skips("Declares no door".into()),
            Some(_) => no_guide(Id::DoorsDisagree),
        };
    };
    match (declared, overall(assessed)) {
        (None, _) => Check::Skips("Declares no door".into()),
        (Some(_), None) => Check::Skips("No door assessed".into()),
        (Some(d), Some(a)) if d == a => Check::Skips(format!(
            "Declared and assessed doors agree: {}",
            door_kind(a)
        )),
        (Some(d), Some(a)) => Check::Holds(format!(
            "Declares {}, a guide assessed {}",
            door(Some(d)),
            door_kind(a)
        )),
    }
}

/// Waiting for a guide's assessed doors for this head.
fn no_guide(id: Id) -> Check {
    Check::Unmet(Reason::waiting(id, "", "No guide for this head yet"))
}

/// "a one-way door" / "no door".
fn door(d: Option<DoorKind>) -> String {
    match d {
        Some(d) => format!("a {} door", door_kind(d)),
        None => "no door".into(),
    }
}
