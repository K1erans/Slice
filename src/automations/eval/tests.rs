use super::{Facts, Need, Verdict, evaluate};
use crate::automations::risk::{Tier, defaults};
use crate::automations::{Action, Authors, Changed, Condition, Event, Job, Rule};
use crate::guide::DoorKind;
use crate::state::{PrState, PullRequest};

fn pr() -> PullRequest {
    let mut pr = crate::mock::pull_requests().remove(0);
    pr.number = 42;
    pr.author = "Sam".into();
    pr.base = "main".into();
    pr.head = "sam/refunds".into();
    pr.head_ref = "sam/refunds".into();
    pr.state = PrState::Open;
    pr.labels = vec!["Backend".into()];
    pr.head_sha = "abc".into();
    pr.body = "Refunds.".into();
    pr
}

fn rule(conditions: Vec<Condition>) -> Rule {
    Rule {
        id: "r1".into(),
        name: "Guide".into(),
        enabled: true,
        when: Event::Pushed,
        conditions,
        actions: vec![Action::Run {
            job: Job::Guide,
            engine: None,
        }],
    }
}

fn file(path: &str, added: usize, removed: usize) -> Changed {
    Changed {
        path: path.into(),
        added,
        removed,
    }
}

struct Known {
    pr: PullRequest,
    me: String,
    files: Option<Vec<Changed>>,
    assessed: Option<Vec<Option<DoorKind>>>,
    sensitive: Vec<String>,
}

impl Known {
    fn new() -> Self {
        Self {
            pr: pr(),
            me: "tester".into(),
            files: None,
            assessed: None,
            sensitive: defaults(),
        }
    }

    fn files(mut self, files: Vec<Changed>) -> Self {
        self.files = Some(files);
        self
    }

    fn doors(mut self, doors: &[Option<DoorKind>]) -> Self {
        self.assessed = Some(doors.to_vec());
        self
    }

    fn check(&self, conditions: Vec<Condition>) -> Verdict {
        let facts = Facts {
            pr: &self.pr,
            me: &self.me,
            files: self.files.as_deref(),
            moved_from: &[],
            assessed: self.assessed.as_deref(),
            sensitive: &self.sensitive,
        };
        evaluate(&rule(conditions), &facts)
    }
}

fn matched(lines: &[&str]) -> Verdict {
    Verdict::Match(lines.iter().map(|l| l.to_string()).collect())
}

fn miss(reason: &str) -> Verdict {
    Verdict::Miss(reason.into())
}

#[test]
fn no_conditions_match_every_pull_request() {
    assert_eq!(Known::new().check(vec![]), matched(&[]));
}

#[test]
fn author_me_compares_the_login_case_insensitively() {
    let mut k = Known::new();
    k.me = "sam".into();
    assert_eq!(
        k.check(vec![Condition::Author(Authors::Me)]),
        matched(&["Author is you"])
    );
    k.me = "tester".into();
    assert_eq!(
        k.check(vec![Condition::Author(Authors::Me)]),
        miss("Author is Sam, not you")
    );
}

#[test]
fn author_anyone_always_matches() {
    assert_eq!(
        Known::new().check(vec![Condition::Author(Authors::Anyone)]),
        matched(&["Any author"])
    );
}

#[test]
fn author_list_is_case_insensitive() {
    let k = Known::new();
    let list = |names: &[&str]| {
        Condition::Author(Authors::List(names.iter().map(|n| n.to_string()).collect()))
    };
    assert_eq!(
        k.check(vec![list(&["alex", "SAM"])]),
        matched(&["Author is Sam"])
    );
    assert_eq!(
        k.check(vec![list(&["alex", "kim"])]),
        miss("Author is Sam, not alex or kim")
    );
    assert_eq!(
        k.check(vec![list(&[])]),
        miss("Author is Sam, and no authors are listed")
    );
}

#[test]
fn base_branch_uses_the_glob() {
    let k = Known::new();
    assert_eq!(
        k.check(vec![Condition::BaseBranch("main".into())]),
        matched(&["Base branch matches main"])
    );
    let mut k = Known::new();
    k.pr.base = "develop".into();
    assert_eq!(
        k.check(vec![Condition::BaseBranch("main".into())]),
        miss("Base branch is develop, not main")
    );
    k.pr.base = "release/1.2".into();
    assert_eq!(
        k.check(vec![Condition::BaseBranch("release/*".into())]),
        matched(&["Base branch matches release/*"])
    );
}

#[test]
fn branch_pattern_reads_the_head_branch_name() {
    let mut k = Known::new();
    k.pr.head = "fork-owner:sam/refunds".into();
    assert_eq!(
        k.check(vec![Condition::BranchPattern("sam/*".into())]),
        matched(&["Branch matches sam/*"])
    );
    assert_eq!(
        k.check(vec![Condition::BranchPattern("feat/**".into())]),
        miss("Branch is sam/refunds, not feat/**")
    );
}

#[test]
fn draft_matches_drafts_or_ready_pull_requests() {
    let mut k = Known::new();
    assert_eq!(
        k.check(vec![Condition::Draft(false)]),
        matched(&["Ready for review"])
    );
    assert_eq!(
        k.check(vec![Condition::Draft(true)]),
        miss("Ready for review, not a draft")
    );
    k.pr.state = PrState::Draft;
    assert_eq!(k.check(vec![Condition::Draft(true)]), matched(&["Draft"]));
    assert_eq!(
        k.check(vec![Condition::Draft(false)]),
        miss("Draft, not ready for review")
    );
}

#[test]
fn labels_are_case_insensitive() {
    let k = Known::new();
    assert_eq!(
        k.check(vec![Condition::Label("backend".into())]),
        matched(&["Label backend"])
    );
    assert_eq!(
        k.check(vec![Condition::Label("frontend".into())]),
        miss("No label frontend")
    );
}

#[test]
fn changed_paths_wait_for_files_then_match_any_glob() {
    let paths = || Condition::ChangedPaths(vec!["docs/**".into(), "src/auth/**".into()]);
    assert_eq!(
        Known::new().check(vec![paths()]),
        Verdict::Waiting(Need::Files)
    );
    let k = Known::new().files(vec![
        file("src/main.rs", 1, 0),
        file("src/auth/key.rs", 2, 0),
    ]);
    assert_eq!(
        k.check(vec![paths()]),
        matched(&["Changes src/auth/key.rs"])
    );
    let k = Known::new().files(vec![file("src/main.rs", 1, 0)]);
    assert_eq!(
        k.check(vec![paths()]),
        miss("No changed file matches docs/** or src/auth/**")
    );
}

#[test]
fn size_leaves_noise_out() {
    let under = || Condition::SizeUnder(10);
    assert_eq!(
        Known::new().check(vec![under()]),
        Verdict::Waiting(Need::Files)
    );
    let k = Known::new().files(vec![file("src/a.rs", 5, 4), file("Cargo.lock", 300, 200)]);
    assert_eq!(k.check(vec![under()]), matched(&["Size 9 lines, under 10"]));
    let k = Known::new().files(vec![file("src/a.rs", 6, 4)]);
    assert_eq!(k.check(vec![under()]), miss("Size 10 lines, not under 10"));
}

#[test]
fn risk_tier_names_the_tier_and_its_counts() {
    let tiers = |t: &[Tier]| Condition::RiskTier(t.to_vec());
    assert_eq!(
        Known::new().check(vec![tiers(&[Tier::Lite])]),
        Verdict::Waiting(Need::Files)
    );
    let k = Known::new().files(vec![
        file("src/a.rs", 30, 2),
        file("src/b.rs", 10, 0),
        file("src/c.rs", 0, 0),
        file("Cargo.lock", 900, 0),
    ]);
    assert_eq!(
        k.check(vec![tiers(&[Tier::Lite, Tier::Full])]),
        matched(&["Risk tier lite (42 lines, 3 files)"])
    );
    assert_eq!(
        k.check(vec![tiers(&[Tier::Trivial])]),
        miss("Risk tier lite (42 lines, 3 files), not trivial")
    );
    let k = Known::new().files(vec![file("src/auth/a.rs", 1, 0)]);
    assert_eq!(
        k.check(vec![tiers(&[Tier::Trivial, Tier::Lite])]),
        miss("Risk tier full (1 line, 1 file), not trivial or lite")
    );
}

#[test]
fn declared_door_reads_the_body_and_never_waits() {
    let mut k = Known::new();
    assert_eq!(
        k.check(vec![Condition::DeclaredDoor(None)]),
        matched(&["Declares no door"])
    );
    assert_eq!(
        k.check(vec![Condition::DeclaredDoor(Some(DoorKind::OneWay))]),
        miss("Declares no door, not a one-way door")
    );
    k.pr.body = "Text.\n\n## Merge danger\n\n**Door:** one-way\n".into();
    assert_eq!(
        k.check(vec![Condition::DeclaredDoor(Some(DoorKind::OneWay))]),
        matched(&["Declares a one-way door"])
    );
    assert_eq!(
        k.check(vec![Condition::DeclaredDoor(Some(DoorKind::TwoWay))]),
        miss("Declares a one-way door, not a two-way door")
    );
    assert_eq!(
        k.check(vec![Condition::DeclaredDoor(None)]),
        miss("Declares a one-way door, not none")
    );
}

#[test]
fn any_one_way_waits_for_a_guide() {
    let any = || vec![Condition::AnyOneWay];
    assert_eq!(Known::new().check(any()), Verdict::Waiting(Need::Doors));
    let k = Known::new().doors(&[None, Some(DoorKind::TwoWay), Some(DoorKind::OneWay)]);
    assert_eq!(k.check(any()), matched(&["A chapter is a one-way door"]));
    let k = Known::new().doors(&[Some(DoorKind::TwoWay), None]);
    assert_eq!(k.check(any()), miss("No chapter is a one-way door"));
}

#[test]
fn doors_disagree_compares_declared_with_assessed() {
    let disagree = || vec![Condition::DoorsDisagree];
    let mut k = Known::new();
    k.pr.body = "## Merge danger\n**Door:** two-way\n".into();
    assert_eq!(k.check(disagree()), Verdict::Waiting(Need::Doors));
    let k1 = Known {
        assessed: Some(vec![Some(DoorKind::TwoWay), Some(DoorKind::OneWay)]),
        ..k
    };
    assert_eq!(
        k1.check(disagree()),
        matched(&["Declares a two-way door, a guide assessed one-way"])
    );
    let k2 = Known {
        assessed: Some(vec![Some(DoorKind::TwoWay), None]),
        ..k1
    };
    assert_eq!(
        k2.check(disagree()),
        miss("Declared and assessed doors agree: two-way")
    );
    let k3 = Known {
        assessed: Some(vec![None]),
        ..k2
    };
    assert_eq!(k3.check(disagree()), miss("No door assessed"));
    let mut k4 = Known {
        assessed: Some(vec![Some(DoorKind::OneWay)]),
        ..k3
    };
    k4.pr.body = "No door here.".into();
    assert_eq!(k4.check(disagree()), miss("Declares no door"));
    k4.assessed = None;
    assert_eq!(
        k4.check(disagree()),
        miss("Declares no door"),
        "nothing declared can't disagree: no need to wait for a guide"
    );
}

#[test]
fn every_matched_condition_gives_a_line_in_rule_order() {
    let mut k = Known::new().files(vec![file("src/a.rs", 3, 0)]);
    k.me = "SAM".into();
    assert_eq!(
        k.check(vec![
            Condition::Label("backend".into()),
            Condition::Author(Authors::Me),
            Condition::SizeUnder(100),
        ]),
        matched(&["Label backend", "Author is you", "Size 3 lines, under 100"])
    );
}

#[test]
fn the_first_failing_condition_is_the_reason() {
    let k = Known::new();
    assert_eq!(
        k.check(vec![
            Condition::Label("backend".into()),
            Condition::BaseBranch("develop".into()),
            Condition::Label("frontend".into()),
        ]),
        miss("Base branch is main, not develop")
    );
}

#[test]
fn a_known_miss_beats_waiting() {
    let k = Known::new();
    assert_eq!(
        k.check(vec![
            Condition::AnyOneWay,
            Condition::SizeUnder(10),
            Condition::Label("frontend".into()),
        ]),
        miss("No label frontend"),
        "never wait for a guide or files on a rule already ruled out"
    );
}

#[test]
fn files_are_waited_for_before_doors() {
    let k = Known::new();
    assert_eq!(
        k.check(vec![Condition::AnyOneWay, Condition::SizeUnder(10)]),
        Verdict::Waiting(Need::Files)
    );
    let k = Known::new().files(vec![file("a.rs", 1, 0)]);
    assert_eq!(
        k.check(vec![Condition::AnyOneWay, Condition::SizeUnder(10)]),
        Verdict::Waiting(Need::Doors)
    );
    let k = Known::new().files(vec![file("a.rs", 20, 0)]);
    assert_eq!(
        k.check(vec![Condition::AnyOneWay, Condition::SizeUnder(10)]),
        miss("Size 20 lines, not under 10"),
        "files known: the size miss wins over waiting for doors"
    );
}

#[test]
fn a_merged_or_closed_pull_request_is_neither_draft_nor_ready() {
    let mut k = Known::new();
    for (state, word) in [(PrState::Merged, "Merged"), (PrState::Closed, "Closed")] {
        k.pr.state = state;
        assert_eq!(k.check(vec![Condition::Draft(false)]), miss(word));
        assert_eq!(k.check(vec![Condition::Draft(true)]), miss(word));
    }
}

#[test]
fn file_conditions_wait_for_files_not_a_guide() {
    for condition in [
        Condition::OnlyTouches(vec!["docs/**".into()]),
        Condition::NeverTouches(vec!["src/auth/**".into()]),
        Condition::FilesAtMost(3),
    ] {
        assert_eq!(
            Known::new().check(vec![condition.clone(), Condition::AnyOneWay]),
            Verdict::Waiting(Need::Files),
            "{condition:?}"
        );
    }
}
