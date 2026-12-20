use super::*;
use crate::rules::condition::Id;
use crate::rules::snapshot::{CheckKind, CheckState, CommitCheck, Poster};
use crate::rules::verdict::Reason;

const HEAD: &str = "head1";
const OLD: &str = "old1";

fn run(name: &str, state: CheckState, commit: &str) -> CommitCheck {
    CommitCheck {
        name: name.into(),
        kind: CheckKind::Run,
        state,
        required: false,
        commit: commit.into(),
        poster: None,
        description: String::new(),
        summary: String::new(),
        updated_at: 0,
        suite: String::new(),
    }
}

fn status(name: &str, state: CheckState, commit: &str) -> CommitCheck {
    CommitCheck {
        kind: CheckKind::Status,
        poster: Some(Poster {
            login: "ci-bot".into(),
            maintainer: false,
        }),
        updated_at: 0,
        ..run(name, state, commit)
    }
}

fn door(login: &str, maintainer: bool, description: &str, commit: &str) -> CommitCheck {
    CommitCheck {
        poster: Some(Poster {
            login: login.into(),
            maintainer,
        }),
        description: description.into(),
        updated_at: 0,
        ..status(DOOR_STATUS, CheckState::Passed, commit)
    }
}

fn pr(checks: Vec<CommitCheck>) -> Snapshot {
    Snapshot {
        head: HEAD.into(),
        checks,
        ..Snapshot::default()
    }
}

fn names(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

fn trusted(list: &[&str]) -> Vec<String> {
    names(list)
}

const TWO_WAY_BODY: &str = "## Merge Danger\n\n**Door:** two-way\n";
const ONE_WAY_BODY: &str = "## Merge Danger\n\n**Door:** one-way\n";

use CheckState::{Cancelled, Failed, Passed, Pending};

#[test]
fn passed_check_runs_and_statuses_hold() {
    let snap = pr(vec![
        run("ci / test", Passed, HEAD),
        status("deploy", Passed, HEAD),
    ]);
    assert_eq!(
        checks_passed(&names(&["ci / test", "deploy"]), &snap),
        Check::Holds("ci / test and deploy passed".into())
    );
}

#[test]
fn a_pending_check_waits() {
    for check in [
        run("ci / test", Pending, HEAD),
        status("ci / test", Pending, HEAD),
    ] {
        assert_eq!(
            checks_passed(&names(&["ci / test"]), &pr(vec![check])),
            Check::Unmet(Reason::waiting(
                Id::ChecksPassed,
                "ci / test",
                "ci / test is still running"
            ))
        );
    }
}

#[test]
fn a_failed_check_blocks() {
    for check in [
        run("ci / test", Failed, HEAD),
        status("ci / test", Failed, HEAD),
    ] {
        assert_eq!(
            checks_passed(&names(&["ci / test"]), &pr(vec![check])),
            Check::Unmet(Reason::blocked(
                Id::ChecksPassed,
                "ci / test",
                "ci / test failed"
            ))
        );
    }
}

#[test]
fn a_cancelled_check_blocks() {
    for check in [
        run("ci / test", Cancelled, HEAD),
        status("ci / test", Cancelled, HEAD),
    ] {
        assert_eq!(
            checks_passed(&names(&["ci / test"]), &pr(vec![check])),
            Check::Unmet(Reason::blocked(
                Id::ChecksPassed,
                "ci / test",
                "ci / test was cancelled"
            ))
        );
    }
}

#[test]
fn a_check_only_on_an_older_commit_hasnt_reported() {
    let snap = pr(vec![run("ci / test", Passed, OLD)]);
    assert_eq!(
        checks_passed(&names(&["ci / test"]), &snap),
        Check::Unmet(Reason::blocked(
            Id::ChecksPassed,
            "ci / test",
            "ci / test hasn't reported on the head"
        ))
    );
}

#[test]
fn the_newest_entry_for_a_name_counts() {
    let rerun = pr(vec![
        run("ci / test", Failed, HEAD),
        run("ci / test", Passed, HEAD),
    ]);
    assert_eq!(
        checks_passed(&names(&["ci / test"]), &rerun),
        Check::Holds("ci / test passed".into())
    );
    let broke = pr(vec![
        run("ci / test", Passed, HEAD),
        run("ci / test", Failed, HEAD),
    ]);
    assert!(matches!(
        checks_passed(&names(&["ci / test"]), &broke),
        Check::Unmet(_)
    ));
}

#[test]
fn a_newer_entry_on_another_commit_doesnt_hide_the_heads() {
    let snap = pr(vec![
        run("ci / test", Passed, HEAD),
        run("ci / test", Failed, OLD),
    ]);
    assert_eq!(
        checks_passed(&names(&["ci / test"]), &snap),
        Check::Holds("ci / test passed".into())
    );
}

#[test]
fn names_are_trimmed_but_case_sensitive() {
    let snap = pr(vec![run(" ci / test ", Passed, HEAD)]);
    assert_eq!(
        checks_passed(&names(&["ci / test  "]), &snap),
        Check::Holds("ci / test passed".into())
    );
    assert!(matches!(
        checks_passed(&names(&["CI / test"]), &snap),
        Check::Unmet(_)
    ));
}

#[test]
fn a_blocking_check_is_named_before_a_waiting_one_and_the_rest_follow() {
    let snap = pr(vec![
        run("build", Pending, HEAD),
        run("lint", Failed, HEAD),
        run("test", Passed, HEAD),
    ]);
    assert_eq!(
        checks_passed(&names(&["build", "test", "lint", "docs"]), &snap),
        Check::Unmet(Reason::blocked(
            Id::ChecksPassed,
            "lint",
            "lint failed; docs hasn't reported on the head; build is still running"
        ))
    );
}

#[test]
fn many_failing_checks_are_counted_not_listed() {
    let snap = pr(vec![]);
    let many = names(&["a", "b", "c", "d", "e"]);
    assert_eq!(
        checks_passed(&many, &snap),
        Check::Unmet(Reason::blocked(
            Id::ChecksPassed,
            "a",
            "a hasn't reported on the head, and 4 more checks haven't passed"
        ))
    );
}

#[test]
fn duplicate_names_are_reported_once() {
    let snap = pr(vec![run("lint", Failed, HEAD)]);
    assert_eq!(
        checks_passed(&names(&["lint", " lint"]), &snap),
        Check::Unmet(Reason::blocked(Id::ChecksPassed, "lint", "lint failed"))
    );
}

#[test]
fn many_passed_checks_are_counted() {
    let list = ["a", "b", "c", "d"];
    let snap = pr(list.iter().map(|n| run(n, Passed, HEAD)).collect());
    assert_eq!(
        checks_passed(&names(&list), &snap),
        Check::Holds("4 checks passed".into())
    );
}

#[test]
fn no_named_checks_holds() {
    assert_eq!(
        checks_passed(&[], &pr(vec![])),
        Check::Holds("No checks named".into())
    );
}

#[test]
fn a_door_status_from_a_maintainer_counts_without_being_listed() {
    let snap = pr(vec![door("Maya", true, "Two-way door", HEAD)]);
    assert_eq!(
        two_way_doors_only(&snap, &[]),
        Check::Holds("Slice assessed a two-way door".into())
    );
}

#[test]
fn a_door_status_from_a_listed_login_counts_ignoring_case() {
    let snap = pr(vec![door("Slice-Bot", false, "one-way", HEAD)]);
    assert_eq!(
        two_way_doors_only(&snap, &trusted(&[" slice-bot "])),
        Check::Unmet(Reason::blocked(
            Id::TwoWayDoorsOnly,
            "one-way",
            "Slice assessed a one-way door"
        ))
    );
}

#[test]
fn an_untrusted_door_status_is_ignored_and_the_reason_says_so() {
    let snap = pr(vec![door("mallory", false, "Two-way door", HEAD)]);
    let reason = Reason::waiting(
        Id::TwoWayDoorsOnly,
        "mallory",
        "Slice / door was posted by mallory, who isn't trusted",
    );
    assert_eq!(
        two_way_doors_only(&snap, &trusted(&["kk"])),
        Check::Unmet(reason)
    );
}

#[test]
fn an_untrusted_door_status_newer_than_a_trusted_one_is_ignored() {
    let snap = pr(vec![
        door("kk", false, "One-way door", HEAD),
        door("mallory", false, "Two-way door", HEAD),
    ]);
    assert!(matches!(
        two_way_doors_only(&snap, &trusted(&["kk"])),
        Check::Unmet(Reason {
            severity: crate::rules::verdict::Severity::Blocked,
            ..
        })
    ));
}

#[test]
fn a_trusted_door_status_on_an_older_commit_is_ignored() {
    let snap = pr(vec![door("kk", true, "Two-way door", OLD)]);
    assert_eq!(
        two_way_doors_only(&snap, &[]),
        Check::Unmet(Reason::waiting(
            Id::TwoWayDoorsOnly,
            "",
            "No Slice / door status on the head yet"
        ))
    );
}

#[test]
fn the_newest_trusted_door_status_counts() {
    let snap = pr(vec![
        door("kk", true, "One-way door", HEAD),
        door("kk", true, "Two-way door", HEAD),
    ]);
    assert_eq!(
        two_way_doors_only(&snap, &[]),
        Check::Holds("Slice assessed a two-way door".into())
    );
}

#[test]
fn a_check_run_named_like_the_door_status_isnt_one() {
    let mut fake = door("kk", true, "Two-way door", HEAD);
    fake.kind = CheckKind::Run;
    fake.poster = None;
    assert_eq!(
        two_way_doors_only(&pr(vec![fake]), &[]),
        Check::Unmet(Reason::waiting(
            Id::TwoWayDoorsOnly,
            "",
            "No Slice / door status on the head yet"
        ))
    );
}

#[test]
fn a_door_status_with_no_poster_is_untrusted() {
    let mut anon = door("kk", true, "Two-way door", HEAD);
    anon.poster = None;
    assert_eq!(
        two_way_doors_only(&pr(vec![anon]), &[]),
        Check::Unmet(Reason::waiting(
            Id::TwoWayDoorsOnly,
            "",
            "Slice / door was posted by an unknown account, which isn't trusted"
        ))
    );
}

#[test]
fn a_trusted_door_status_that_isnt_a_door_blocks() {
    let snap = pr(vec![door("kk", true, "Assessing…", HEAD)]);
    assert_eq!(
        two_way_doors_only(&snap, &[]),
        Check::Unmet(Reason::blocked(
            Id::TwoWayDoorsOnly,
            "Assessing…",
            "Slice / door says \"Assessing…\", which isn't a door"
        ))
    );
}

#[test]
fn declared_door_matches_holds_when_they_agree() {
    let snap = Snapshot {
        body: TWO_WAY_BODY.into(),
        ..pr(vec![door("kk", true, "Two-way door", HEAD)])
    };
    assert_eq!(
        declared_door_matches(&snap, &[]),
        Check::Holds("Declares a two-way door, as Slice assessed".into())
    );
}

#[test]
fn declared_door_matches_blocks_on_a_mismatch() {
    let snap = Snapshot {
        body: TWO_WAY_BODY.into(),
        ..pr(vec![door("kk", true, "One-way door", HEAD)])
    };
    assert_eq!(
        declared_door_matches(&snap, &[]),
        Check::Unmet(Reason::blocked(
            Id::DeclaredDoorMatches,
            "One-way door",
            "Declares a two-way door, Slice assessed one-way"
        ))
    );
}

#[test]
fn declared_door_matches_blocks_when_the_body_declares_none() {
    let snap = pr(vec![door("kk", true, "One-way door", HEAD)]);
    assert_eq!(
        declared_door_matches(&snap, &[]),
        Check::Unmet(Reason::blocked(
            Id::DeclaredDoorMatches,
            "",
            "The description declares no door"
        ))
    );
}

#[test]
fn declared_door_matches_ignores_an_untrusted_status() {
    let snap = Snapshot {
        body: ONE_WAY_BODY.into(),
        ..pr(vec![door("mallory", false, "One-way door", HEAD)])
    };
    assert_eq!(
        declared_door_matches(&snap, &[]),
        Check::Unmet(Reason::waiting(
            Id::DeclaredDoorMatches,
            "mallory",
            "Slice / door was posted by mallory, who isn't trusted"
        ))
    );
}

#[test]
fn declared_door_matches_waits_for_a_status_on_the_head() {
    let snap = Snapshot {
        body: ONE_WAY_BODY.into(),
        ..pr(vec![door("kk", true, "One-way door", OLD)])
    };
    assert_eq!(
        declared_door_matches(&snap, &[]),
        Check::Unmet(Reason::waiting(
            Id::DeclaredDoorMatches,
            "",
            "No Slice / door status on the head yet"
        ))
    );
}

#[test]
fn a_failed_check_run_isnt_hidden_by_a_later_passing_status_of_the_same_name() {
    let snap = pr(vec![
        run("ci", CheckState::Failed, HEAD),
        status(" ci", CheckState::Passed, HEAD),
    ]);
    assert_eq!(
        checks_passed(&names(&["ci"]), &snap),
        Check::Unmet(Reason::blocked(Id::ChecksPassed, "ci", "ci failed"))
    );
}

#[test]
fn the_newest_of_each_kind_counts_and_the_worse_one_decides() {
    let snap = pr(vec![
        run("ci", CheckState::Failed, HEAD),
        run("ci", CheckState::Passed, HEAD),
        status("ci", CheckState::Pending, HEAD),
    ]);
    assert_eq!(
        checks_passed(&names(&["ci"]), &snap),
        Check::Unmet(Reason::waiting(
            Id::ChecksPassed,
            "ci",
            "ci is still running"
        ))
    );
    let both_passed = pr(vec![
        status("ci", CheckState::Failed, HEAD),
        run("ci", CheckState::Passed, HEAD),
        status("ci", CheckState::Passed, HEAD),
    ]);
    assert!(matches!(
        checks_passed(&names(&["ci"]), &both_passed),
        Check::Holds(_)
    ));
}

#[test]
fn nothing_is_on_an_unknown_head() {
    let snap = Snapshot {
        head: String::new(),
        ..pr(vec![run("ci", CheckState::Passed, "")])
    };
    assert_eq!(
        checks_passed(&names(&["ci"]), &snap),
        Check::Unmet(Reason::blocked(
            Id::ChecksPassed,
            "ci",
            "ci hasn't reported on the head"
        ))
    );
}

fn in_suite(name: &str, state: CheckState, suite: &str) -> CommitCheck {
    CommitCheck {
        suite: suite.into(),
        ..run(name, state, HEAD)
    }
}

#[test]
fn a_same_named_check_in_another_suite_doesnt_hide_a_failure() {
    // A monorepo: the backend workflow's `test` failed, the frontend workflow's `test` passed later.
    let snap = pr(vec![
        in_suite("test", Failed, "15368/100"),
        in_suite("test", Passed, "15368/200"),
    ]);
    assert_eq!(
        checks_passed(&names(&["test"]), &snap),
        Check::Unmet(Reason::blocked(Id::ChecksPassed, "test", "test failed"))
    );
}

#[test]
fn another_apps_same_named_pass_doesnt_hide_a_failure_in_any_order() {
    for checks in [
        vec![
            in_suite("test", Failed, "1/10"),
            in_suite("test", Passed, "2/20"),
        ],
        vec![
            in_suite("test", Passed, "2/20"),
            in_suite("test", Failed, "1/10"),
        ],
    ] {
        assert_eq!(
            checks_passed(&names(&["test"]), &pr(checks)),
            Check::Unmet(Reason::blocked(Id::ChecksPassed, "test", "test failed"))
        );
    }
}

#[test]
fn a_rerun_in_the_same_suite_replaces_the_earlier_run() {
    let snap = pr(vec![
        in_suite("test", Failed, "15368/100"),
        in_suite("test", Passed, "15368/100"),
        in_suite("test", Passed, "15368/200"),
    ]);
    assert_eq!(
        checks_passed(&names(&["test"]), &snap),
        Check::Holds("test passed".into())
    );
}

#[test]
fn across_suites_failed_beats_cancelled_beats_pending_beats_passed() {
    let cases = [
        (
            vec![Passed, Pending],
            Some(Reason::waiting(
                Id::ChecksPassed,
                "test",
                "test is still running",
            )),
        ),
        (
            vec![Pending, Cancelled],
            Some(Reason::blocked(
                Id::ChecksPassed,
                "test",
                "test was cancelled",
            )),
        ),
        (
            vec![Cancelled, Failed, Passed],
            Some(Reason::blocked(Id::ChecksPassed, "test", "test failed")),
        ),
        (vec![Passed, Passed], None),
    ];
    for (states, want) in cases {
        let checks = states
            .iter()
            .enumerate()
            .map(|(i, s)| in_suite("test", *s, &format!("1/{i}")))
            .collect();
        let got = checks_passed(&names(&["test"]), &pr(checks));
        match want {
            Some(reason) => assert_eq!(got, Check::Unmet(reason), "{states:?}"),
            None => assert_eq!(got, Check::Holds("test passed".into()), "{states:?}"),
        }
    }
}

#[test]
fn suites_on_an_older_commit_dont_count() {
    let snap = pr(vec![
        CommitCheck {
            commit: OLD.into(),
            ..in_suite("test", Failed, "1/10")
        },
        in_suite("test", Passed, "1/20"),
    ]);
    assert_eq!(
        checks_passed(&names(&["test"]), &snap),
        Check::Holds("test passed".into())
    );
}

#[test]
fn a_padded_name_in_another_suite_is_the_same_name() {
    let snap = pr(vec![
        in_suite(" test", Failed, "1/10"),
        in_suite("test ", Passed, "1/20"),
    ]);
    assert_eq!(
        checks_passed(&names(&["test"]), &snap),
        Check::Unmet(Reason::blocked(Id::ChecksPassed, "test", "test failed"))
    );
}
