use crate::rules::{
    Applies, Authors, BotScore, Changed, CheckKind, CheckState, CommitCheck, Condition, Decision,
    Id, MergeRule, MergeRules, Mergeable, Method, Mode, Outcome, ParseError, PrState, Reason,
    Review, ReviewDecision, ReviewState, RuleRef, RulesFile, Score, Skip, Snapshot, Step, Verdict,
    Viewer, decide, evaluate,
};

/// An open, mergeable pull request against main with nothing else known against it.
fn pr() -> Snapshot {
    Snapshot {
        author: "carol".into(),
        base: "main".into(),
        head_ref: "feature".into(),
        head: "h2".into(),
        state: PrState::Open,
        mergeable: Mergeable::Clean,
        files: Some(vec![changed("src/lib.rs", 10)]),
        ..Snapshot::default()
    }
}

fn changed(path: &str, lines: usize) -> Changed {
    Changed {
        path: path.into(),
        added: lines,
        removed: 0,
    }
}

fn rule(name: &str, mode: Mode, conditions: Vec<Condition>) -> MergeRule {
    MergeRule {
        name: name.into(),
        mode,
        merge_method: Method::Squash,
        approvals: 0,
        conditions,
    }
}

fn file(rules: Vec<MergeRule>) -> RulesFile {
    RulesFile::Rules(MergeRules {
        version: 1,
        trusted: vec![],
        rules,
    })
}

fn check(name: &str, state: CheckState, required: bool, commit: &str) -> CommitCheck {
    CommitCheck {
        name: name.into(),
        kind: CheckKind::Run,
        state,
        required,
        commit: commit.into(),
        poster: None,
        description: String::new(),
        summary: String::new(),
        updated_at: 0,
    }
}

fn review(author: &str, state: ReviewState) -> Review {
    Review {
        author: author.into(),
        state,
        commit: "h1".into(),
        body: String::new(),
        can_write: true,
        submitted_at: 0,
    }
}

/// The reasons `snap` gets from a rule with no conditions: the floor alone.
fn floor(snap: &Snapshot, mode: Mode) -> Vec<Reason> {
    match evaluate(&rule("Any", mode, vec![]), snap, &[]) {
        Applies::Yes(verdict) => verdict.reasons().to_vec(),
        Applies::No(lines) => panic!("a rule without conditions skipped: {lines:?}"),
    }
}

fn texts(reasons: &[Reason]) -> Vec<&str> {
    reasons.iter().map(|r| r.text.as_str()).collect()
}

fn shared(decision: &Decision) -> &Outcome {
    decision.shared.as_ref().expect("a shared outcome")
}

// The floor (AM-05).

#[test]
fn a_clean_open_pull_request_passes_the_floor() {
    assert_eq!(floor(&pr(), Mode::Automatic), vec![]);
    let unstable = Snapshot {
        mergeable: Mergeable::Unstable,
        ..pr()
    };
    assert_eq!(floor(&unstable, Mode::Ask), vec![]);
}

#[test]
fn a_draft_is_blocked_once_even_though_github_also_says_draft() {
    let snap = Snapshot {
        state: PrState::Draft,
        mergeable: Mergeable::Draft,
        ..pr()
    };
    assert_eq!(
        floor(&snap, Mode::Ask),
        vec![Reason::blocked(Id::Draft, "", "Draft")]
    );
}

#[test]
fn a_merged_or_closed_pull_request_is_blocked() {
    let merged = Snapshot {
        state: PrState::Merged,
        ..pr()
    };
    let closed = Snapshot {
        state: PrState::Closed,
        ..pr()
    };
    assert_eq!(
        floor(&merged, Mode::Ask),
        vec![Reason::blocked(Id::Closed, "", "Already merged")]
    );
    assert_eq!(
        floor(&closed, Mode::Ask),
        vec![Reason::blocked(Id::Closed, "", "Closed")]
    );
}

#[test]
fn a_fork_is_blocked() {
    let snap = Snapshot { fork: true, ..pr() };
    assert_eq!(
        floor(&snap, Mode::Automatic),
        vec![Reason::blocked(Id::Fork, "", "Opened from a fork")]
    );
}

#[test]
fn unsatisfied_branch_protection_is_blocked() {
    let snap = Snapshot {
        mergeable: Mergeable::Blocked,
        ..pr()
    };
    assert_eq!(
        floor(&snap, Mode::Ask),
        vec![Reason::blocked(
            Id::Mergeable,
            "",
            "GitHub's branch protection isn't satisfied"
        )]
    );
}

#[test]
fn branch_protection_waiting_only_on_required_checks_waits() {
    // GitHub says BLOCKED while a required check still runs: the check's own reason says so, and it waits.
    let snap = Snapshot {
        mergeable: Mergeable::Blocked,
        checks: vec![check("ci / test", CheckState::Pending, true, "h2")],
        ..pr()
    };
    let reasons = floor(&snap, Mode::Ask);
    assert_eq!(
        reasons,
        vec![Reason::waiting(
            Id::RequiredChecks,
            "ci / test",
            "ci / test is still running"
        )]
    );
    assert!(matches!(
        Verdict::from_reasons(reasons),
        Verdict::Waiting(_)
    ));
    // Reviews GitHub still wants are someone's to give: blocked.
    let snap = Snapshot {
        review_decision: Some(ReviewDecision::ReviewRequired),
        ..snap
    };
    assert!(
        texts(&floor(&snap, Mode::Ask)).contains(&"GitHub's branch protection isn't satisfied")
    );
    // With every required check done, BLOCKED is someone else's to fix.
    let snap = Snapshot {
        mergeable: Mergeable::Blocked,
        checks: vec![check("ci / test", CheckState::Passed, true, "h2")],
        ..pr()
    };
    assert!(
        texts(&floor(&snap, Mode::Ask)).contains(&"GitHub's branch protection isn't satisfied")
    );
}

#[test]
fn behind_the_base_waits_for_an_automatic_rule_without_approvals_and_blocks_otherwise() {
    let snap = Snapshot {
        mergeable: Mergeable::Behind,
        base: "develop".into(),
        ..pr()
    };
    assert_eq!(
        floor(&snap, Mode::Automatic),
        vec![Reason::waiting(
            Id::Mergeable,
            "develop",
            "Behind develop, the merge App updates the branch"
        )]
    );
    assert_eq!(
        floor(&snap, Mode::Ask),
        vec![Reason::blocked(Id::Mergeable, "develop", "Behind develop")]
    );
}

#[test]
fn behind_the_base_blocks_an_automatic_rule_that_needs_approvals() {
    let snap = Snapshot {
        mergeable: Mergeable::Behind,
        reviews: vec![Review {
            commit: "h2".into(),
            can_write: true,
            submitted_at: 0,
            ..review("dave", ReviewState::Approved)
        }],
        ..pr()
    };
    let needs_one = MergeRule {
        approvals: 1,
        ..rule("Reviewed", Mode::Automatic, vec![])
    };
    let Applies::Yes(verdict) = evaluate(&needs_one, &snap, &[]) else {
        panic!("skipped")
    };
    assert_eq!(texts(verdict.reasons()), vec!["Behind main"]);
}

#[test]
fn conflicts_are_blocked_and_name_the_base() {
    let snap = Snapshot {
        mergeable: Mergeable::Dirty,
        ..pr()
    };
    assert_eq!(
        floor(&snap, Mode::Automatic),
        vec![Reason::blocked(
            Id::Mergeable,
            "main",
            "Conflicts with main"
        )]
    );
}

#[test]
fn unknown_mergeability_waits() {
    let snap = Snapshot {
        mergeable: Mergeable::Unknown,
        ..pr()
    };
    assert_eq!(
        floor(&snap, Mode::Ask),
        vec![Reason::waiting(
            Id::Mergeable,
            "",
            "GitHub is still checking whether it can merge"
        )]
    );
}

#[test]
fn required_checks_on_the_head_wait_or_block_by_their_newest_result() {
    let snap = Snapshot {
        checks: vec![
            check("ci / test", CheckState::Failed, true, "h2"),
            check("ci / test", CheckState::Pending, true, "h2"),
            check("ci / lint", CheckState::Failed, true, "h2"),
            check("deploy", CheckState::Cancelled, true, "h2"),
            check("ci / build", CheckState::Passed, true, "h2"),
        ],
        ..pr()
    };
    assert_eq!(
        floor(&snap, Mode::Ask),
        vec![
            Reason::blocked(Id::RequiredChecks, "ci / lint", "ci / lint failed"),
            Reason::blocked(Id::RequiredChecks, "deploy", "deploy was cancelled"),
            Reason::waiting(
                Id::RequiredChecks,
                "ci / test",
                "ci / test is still running"
            ),
        ]
    );
}

#[test]
fn checks_on_other_commits_and_optional_checks_are_left_to_github() {
    let snap = Snapshot {
        checks: vec![
            check("ci / test", CheckState::Failed, true, "h1"),
            check("ci / test", CheckState::Passed, true, "h2"),
            check("ci / old", CheckState::Failed, true, "h1"),
            check("coverage", CheckState::Failed, false, "h2"),
        ],
        ..pr()
    };
    assert_eq!(floor(&snap, Mode::Ask), vec![]);
}

#[test]
fn a_reviewer_whose_latest_review_requests_changes_blocks_by_name() {
    let snap = Snapshot {
        reviews: vec![
            review("alice", ReviewState::ChangesRequested),
            review("Alice ", ReviewState::Commented),
            review("bob", ReviewState::ChangesRequested),
            review("BOB", ReviewState::Approved),
            review("erin", ReviewState::ChangesRequested),
            review("erin", ReviewState::Dismissed),
        ],
        ..pr()
    };
    assert_eq!(
        floor(&snap, Mode::Ask),
        vec![Reason::blocked(
            Id::ChangesRequested,
            "alice",
            "alice requested changes"
        )]
    );
}

#[test]
fn githubs_changes_requested_decision_blocks_without_a_name_when_no_review_says_who() {
    let snap = Snapshot {
        review_decision: Some(ReviewDecision::ChangesRequested),
        ..pr()
    };
    assert_eq!(
        floor(&snap, Mode::Ask),
        vec![Reason::blocked(
            Id::ChangesRequested,
            "",
            "Changes requested"
        )]
    );
}

#[test]
fn a_do_not_merge_label_blocks_in_any_case_and_padding() {
    let snap = Snapshot {
        labels: vec!["bug".into(), "  Do-Not-Merge ".into()],
        ..pr()
    };
    assert_eq!(
        floor(&snap, Mode::Ask),
        vec![Reason::blocked(
            Id::DoNotMerge,
            "do-not-merge",
            "Labelled do-not-merge"
        )]
    );
    let similar = Snapshot {
        labels: vec!["do-not-merge-yet".into()],
        ..pr()
    };
    assert_eq!(floor(&similar, Mode::Ask), vec![]);
}

#[test]
fn a_pull_request_failing_several_things_lists_every_reason_blocked_first() {
    let snap = Snapshot {
        state: PrState::Draft,
        fork: true,
        mergeable: Mergeable::Unknown,
        checks: vec![
            check("ci / test", CheckState::Pending, true, "h2"),
            check("ci / lint", CheckState::Failed, true, "h2"),
        ],
        review_decision: Some(ReviewDecision::ChangesRequested),
        labels: vec!["do-not-merge".into()],
        files: None,
        ..pr()
    };
    let small = rule("Small", Mode::Ask, vec![Condition::SizeUnder(250)]);
    let Applies::Yes(verdict) = evaluate(&small, &snap, &[]) else {
        panic!("skipped")
    };
    assert!(matches!(verdict, Verdict::Blocked(_)));
    assert_eq!(
        texts(verdict.reasons()),
        vec![
            "Draft",
            "Opened from a fork",
            "ci / lint failed",
            "Changes requested",
            "Labelled do-not-merge",
            "GitHub is still checking whether it can merge",
            "ci / test is still running",
            "Changed files not read yet",
        ]
    );
}

// One rule (AM-04).

#[test]
fn a_rule_whose_conditions_hold_is_ready() {
    let docs = rule(
        "Small",
        Mode::Automatic,
        vec![
            Condition::BaseBranch("main".into()),
            Condition::SizeUnder(250),
        ],
    );
    assert_eq!(evaluate(&docs, &pr(), &[]), Applies::Yes(Verdict::Ready));
}

#[test]
fn a_rule_lists_every_skip_line_in_rule_order_and_nothing_else() {
    let snap = Snapshot {
        state: PrState::Draft,
        files: Some(vec![changed("src/lib.rs", 400)]),
        ..pr()
    };
    let small = rule(
        "Small",
        Mode::Ask,
        vec![
            Condition::Author(Authors::List(vec!["alice".into()])),
            Condition::BaseBranch("main".into()),
            Condition::SizeUnder(250),
            Condition::Label("refactor".into()),
        ],
    );
    assert_eq!(
        evaluate(&small, &snap, &[]),
        Applies::No(vec![
            "Author is carol, not alice".into(),
            "Size 400 lines, not under 250".into(),
            "No label refactor".into(),
        ])
    );
}

#[test]
fn a_skip_wins_over_a_condition_still_waiting() {
    let snap = Snapshot {
        files: None,
        ..pr()
    };
    let rule = rule(
        "Docs",
        Mode::Automatic,
        vec![Condition::SizeUnder(10), Condition::Label("docs".into())],
    );
    assert_eq!(
        evaluate(&rule, &snap, &[]),
        Applies::No(vec!["No label docs".into()])
    );
}

#[test]
fn a_rule_with_zero_approvals_needs_none() {
    let rule = MergeRule {
        approvals: 0,
        ..rule("Any", Mode::Automatic, vec![])
    };
    assert_eq!(evaluate(&rule, &pr(), &[]), Applies::Yes(Verdict::Ready));
}

#[test]
fn the_approvals_reason_comes_after_the_floor_and_before_conditions() {
    let snap = Snapshot {
        fork: true,
        files: None,
        ..pr()
    };
    let rule = MergeRule {
        approvals: 1,
        ..rule("Reviewed", Mode::Ask, vec![Condition::SizeUnder(250)])
    };
    let Applies::Yes(verdict) = evaluate(&rule, &snap, &[]) else {
        panic!("skipped")
    };
    let ids: Vec<Id> = verdict.reasons().iter().map(|r| r.id).collect();
    assert_eq!(ids, vec![Id::Fork, Id::Approvals, Id::SizeUnder]);
}

// Every rule together (AM-13).

fn docs() -> MergeRule {
    rule(
        "Docs",
        Mode::Automatic,
        vec![Condition::ChangedPaths(vec![
            "*.md".into(),
            "docs/**".into(),
        ])],
    )
}

fn small_refactors() -> MergeRule {
    rule(
        "Small refactors",
        Mode::Ask,
        vec![
            Condition::ChangedPaths(vec!["src/**".into()]),
            Condition::SizeUnder(250),
        ],
    )
}

fn rule_ref(rule: &MergeRule) -> Option<RuleRef> {
    Some(RuleRef {
        name: rule.name.clone(),
        mode: rule.mode,
        merge_method: rule.merge_method,
    })
}

#[test]
fn no_rules_file_gives_no_verdict_even_with_personal_rules() {
    let personal = [
        rule("Mine", Mode::Ask, vec![]),
        rule("Fast", Mode::Automatic, vec![]),
    ];
    assert_eq!(
        decide(&RulesFile::Missing, &personal, &pr()),
        Decision {
            shared: None,
            skipped: vec![],
            steps: vec![],
            warnings: vec![],
        }
    );
}

#[test]
fn a_broken_rules_file_blocks_with_its_error_and_names_no_rule() {
    let broken = RulesFile::Broken(ParseError {
        line: 4,
        column: 3,
        message: "unknown key `whne`".into(),
    });
    let decision = decide(&broken, &[], &pr());
    assert_eq!(
        decision.shared,
        Some(Outcome {
            verdict: Verdict::Blocked(vec![Reason::blocked(
                Id::RulesFile,
                "4",
                "The rules file can't be read: line 4: unknown key `whne`"
            )]),
            rule: None,
        })
    );
    assert_eq!(decision.skipped, vec![]);
    assert_eq!(decision.steps, vec![]);
}

#[test]
fn a_file_with_no_rules_gives_no_verdict() {
    assert_eq!(decide(&file(vec![]), &[], &pr()).shared, None);
}

#[test]
fn a_typo_in_the_readme_merges_by_the_docs_rule() {
    let snap = Snapshot {
        files: Some(vec![changed("README.md", 1)]),
        ..pr()
    };
    let decision = decide(&file(vec![docs(), small_refactors()]), &[], &snap);
    assert_eq!(
        decision.shared,
        Some(Outcome {
            verdict: Verdict::Ready,
            rule: rule_ref(&docs()),
        })
    );
    assert_eq!(
        decision.skipped,
        vec![Skip {
            rule: "Small refactors".into(),
            text: "No changed file matches src/**".into(),
        }]
    );
}

#[test]
fn a_small_src_change_waits_for_ci_by_the_small_refactors_rule() {
    let snap = Snapshot {
        files: Some(vec![changed("src/lib.rs", 120)]),
        checks: vec![check("ci / test", CheckState::Pending, true, "h2")],
        ..pr()
    };
    let decision = decide(&file(vec![docs(), small_refactors()]), &[], &snap);
    assert_eq!(
        shared(&decision).verdict,
        Verdict::Waiting(vec![Reason::waiting(
            Id::RequiredChecks,
            "ci / test",
            "ci / test is still running"
        )])
    );
    assert_eq!(shared(&decision).rule, rule_ref(&small_refactors()));
    assert_eq!(decision.skipped.len(), 1);
    assert_eq!(decision.skipped[0].rule, "Docs");
}

#[test]
fn a_change_no_rule_covers_gets_no_verdict_and_lists_why_each_rule_skipped() {
    let snap = Snapshot {
        files: Some(vec![changed("src/lib.rs", 400)]),
        ..pr()
    };
    let decision = decide(&file(vec![docs(), small_refactors()]), &[], &snap);
    assert_eq!(decision.shared, None);
    assert_eq!(
        decision.skipped,
        vec![
            Skip {
                rule: "Docs".into(),
                text: "No changed file matches *.md or docs/**".into(),
            },
            Skip {
                rule: "Small refactors".into(),
                text: "Size 400 lines, not under 250".into(),
            },
        ]
    );
}

#[test]
fn a_one_way_door_blocks_by_the_small_refactors_rule() {
    let rules = vec![
        docs(),
        MergeRule {
            conditions: vec![
                Condition::ChangedPaths(vec!["src/**".into()]),
                Condition::TwoWayDoorsOnly,
            ],
            ..small_refactors()
        },
    ];
    let snap = Snapshot {
        checks: vec![CommitCheck {
            kind: CheckKind::Status,
            poster: Some(crate::rules::Poster {
                login: "carol".into(),
                maintainer: true,
            }),
            description: "One-way door".into(),
            updated_at: 0,
            ..check("Slice / door", CheckState::Failed, false, "h2")
        }],
        ..pr()
    };
    let decision = decide(&file(rules), &[], &snap);
    assert!(matches!(shared(&decision).verdict, Verdict::Blocked(_)));
}

#[test]
fn an_automatic_ready_rule_beats_an_ask_me_ready_rule_listed_first() {
    let ask = rule("Anything", Mode::Ask, vec![]);
    let auto = rule("Fast", Mode::Automatic, vec![]);
    let decision = decide(&file(vec![ask, auto.clone()]), &[], &pr());
    assert_eq!(
        decision.shared,
        Some(Outcome {
            verdict: Verdict::Ready,
            rule: rule_ref(&auto),
        })
    );
}

#[test]
fn an_ask_me_ready_rule_beats_an_automatic_rule_still_waiting() {
    let snap = Snapshot {
        files: None,
        ..pr()
    };
    let auto = rule("Small", Mode::Automatic, vec![Condition::SizeUnder(50)]);
    let ask = rule("Anything", Mode::Ask, vec![]);
    let decision = decide(&file(vec![auto, ask.clone()]), &[], &snap);
    assert_eq!(shared(&decision).verdict, Verdict::Ready);
    assert_eq!(shared(&decision).rule, rule_ref(&ask));
}

#[test]
fn an_automatic_rule_waiting_behind_the_base_beats_an_ask_me_rule_blocked_by_it() {
    let snap = Snapshot {
        mergeable: Mergeable::Behind,
        ..pr()
    };
    let ask = rule("Anything", Mode::Ask, vec![]);
    let auto = rule("Fast", Mode::Automatic, vec![]);
    let decision = decide(&file(vec![ask, auto.clone()]), &[], &snap);
    assert!(matches!(shared(&decision).verdict, Verdict::Waiting(_)));
    assert_eq!(shared(&decision).rule, rule_ref(&auto));
}

#[test]
fn an_approved_dependency_bump_is_ready_by_ask_me_although_the_bot_score_blocks_deps() {
    let deps = MergeRule {
        conditions: vec![
            Condition::Author(Authors::List(vec!["dependabot[bot]".into()])),
            Condition::BotScore(BotScore {
                from: "greptile-apps[bot]".into(),
                find: "Confidence score: {n}/5".into(),
                at_least: Score(4.0),
            }),
        ],
        ..rule("Deps", Mode::Automatic, vec![])
    };
    let reviewed = MergeRule {
        approvals: 1,
        ..rule("Anything reviewed", Mode::Ask, vec![])
    };
    let snap = Snapshot {
        author: "dependabot[bot]".into(),
        reviews: vec![review("dave", ReviewState::Approved)],
        comments: vec![crate::rules::Comment {
            author: "greptile-apps[bot]".into(),
            body: "Confidence score: 3/5".into(),
            created_at: 10,
            updated_at: 10,
        }],
        head_since: Some(5),
        ..pr()
    };
    let decision = decide(&file(vec![deps, reviewed.clone()]), &[], &snap);
    assert_eq!(shared(&decision).verdict, Verdict::Ready);
    assert_eq!(shared(&decision).rule, rule_ref(&reviewed));
}

#[test]
fn ties_go_to_the_first_rule_in_the_file() {
    let snap = Snapshot { fork: true, ..pr() };
    let first = rule("First", Mode::Ask, vec![]);
    let second = rule("Second", Mode::Automatic, vec![]);
    let decision = decide(&file(vec![first.clone(), second]), &[], &snap);
    assert_eq!(shared(&decision).rule, rule_ref(&first));

    let a = rule("A", Mode::Automatic, vec![]);
    let b = rule("B", Mode::Automatic, vec![]);
    let decision = decide(&file(vec![a.clone(), b]), &[], &pr());
    assert_eq!(shared(&decision).rule, rule_ref(&a));
}

// Personal rules (AM-13, Q2).

fn ask_me_file() -> RulesFile {
    file(vec![rule("Anything", Mode::Ask, vec![])])
}

#[test]
fn a_personal_rule_adds_a_step_when_an_ask_me_rule_wins() {
    let snap = Snapshot {
        files: None,
        ..pr()
    };
    let personal = [
        rule("Mine", Mode::Ask, vec![]),
        rule("Small only", Mode::Ask, vec![Condition::SizeUnder(10)]),
        rule(
            "Other base",
            Mode::Ask,
            vec![Condition::BaseBranch("dev".into())],
        ),
    ];
    let decision = decide(&ask_me_file(), &personal, &snap);
    assert_eq!(shared(&decision).verdict, Verdict::Ready);
    assert_eq!(
        decision.steps,
        vec![
            Step {
                rule: "Mine".into(),
                verdict: Verdict::Ready,
            },
            Step {
                rule: "Small only".into(),
                verdict: Verdict::Waiting(vec![Reason::waiting(
                    Id::SizeUnder,
                    "",
                    "Changed files not read yet"
                )]),
            },
        ]
    );
    assert_eq!(decision.warnings, Vec::<String>::new());
}

#[test]
fn personal_rules_skip_the_floor_and_never_change_the_shared_verdict() {
    let snap = Snapshot { fork: true, ..pr() };
    let decision = decide(&ask_me_file(), &[rule("Mine", Mode::Ask, vec![])], &snap);
    assert_eq!(
        texts(shared(&decision).verdict.reasons()),
        vec!["Opened from a fork"]
    );
    assert_eq!(
        decision.steps,
        vec![Step {
            rule: "Mine".into(),
            verdict: Verdict::Ready,
        }]
    );
}

#[test]
fn a_personal_rule_set_to_merge_automatically_is_ignored_with_a_warning() {
    let personal = [rule("Fast lane", Mode::Automatic, vec![])];
    let decision = decide(&ask_me_file(), &personal, &pr());
    assert_eq!(decision.steps, vec![]);
    assert_eq!(
        decision.warnings,
        vec![
            "Your rule Fast lane is set to merge automatically; personal rules can only add steps before you click Merge"
                .to_string()
        ]
    );
}

#[test]
fn a_personal_rule_that_would_loosen_the_shared_rules_is_ignored_with_a_warning() {
    let snap = Snapshot {
        files: Some(vec![changed("src/lib.rs", 400)]),
        ..pr()
    };
    let personal = [
        rule("Anything goes", Mode::Ask, vec![]),
        rule(
            "Docs only",
            Mode::Ask,
            vec![Condition::Label("docs".into())],
        ),
    ];
    let decision = decide(&file(vec![docs(), small_refactors()]), &personal, &snap);
    assert_eq!(decision.shared, None);
    assert_eq!(decision.steps, vec![]);
    assert_eq!(
        decision.warnings,
        vec![
            "Your rule Anything goes can't make this mergeable: no shared rule covers it"
                .to_string()
        ]
    );
}

#[test]
fn personal_rules_stay_silent_when_an_automatic_rule_wins() {
    let personal = [rule("Mine", Mode::Ask, vec![])];
    let decision = decide(
        &file(vec![rule("Fast", Mode::Automatic, vec![])]),
        &personal,
        &pr(),
    );
    assert_eq!(shared(&decision).verdict, Verdict::Ready);
    assert_eq!(decision.steps, vec![]);
    assert_eq!(decision.warnings, Vec::<String>::new());
}

#[test]
fn personal_rules_add_steps_to_an_ask_me_rule_that_is_not_ready_yet() {
    let snap = Snapshot {
        mergeable: Mergeable::Unknown,
        ..pr()
    };
    let decision = decide(&ask_me_file(), &[rule("Mine", Mode::Ask, vec![])], &snap);
    assert!(matches!(shared(&decision).verdict, Verdict::Waiting(_)));
    assert_eq!(decision.steps.len(), 1);
}

#[test]
fn read_it_myself_adds_a_step_with_the_unread_files() {
    let snap = Snapshot {
        viewer: Some(Viewer {
            login: "kk".into(),
            unread_files: Some(3),
            unpublished_comments: Some(0),
        }),
        ..pr()
    };
    let personal = [rule(
        "Read it myself",
        Mode::Ask,
        vec![Condition::AllFilesReviewed],
    )];
    let decision = decide(&ask_me_file(), &personal, &snap);
    assert_eq!(shared(&decision).verdict, Verdict::Ready);
    assert_eq!(decision.steps.len(), 1);
    assert!(matches!(decision.steps[0].verdict, Verdict::Blocked(_)));
}

#[test]
fn a_broken_rules_file_gives_personal_rules_no_steps_and_no_warning() {
    let broken = RulesFile::Broken(ParseError {
        line: 4,
        column: 3,
        message: "unknown key `whne`".into(),
    });
    let personal = [rule("Mine", Mode::Ask, vec![])];
    let decision = decide(&broken, &personal, &pr());
    assert!(matches!(shared(&decision).verdict, Verdict::Blocked(_)));
    assert!(decision.steps.is_empty());
    assert!(decision.warnings.is_empty());
}

// Fix round 1.

#[test]
fn a_drive_by_approval_doesnt_make_an_automatic_rule_ready() {
    let snap = Snapshot {
        reviews: vec![Review {
            commit: "h2".into(),
            can_write: false,
            ..review("stranger", ReviewState::Approved)
        }],
        ..pr()
    };
    let rule = MergeRule {
        approvals: 1,
        ..rule("Reviewed", Mode::Automatic, vec![])
    };
    assert_eq!(
        evaluate(&rule, &snap, &[]),
        Applies::Yes(Verdict::Blocked(vec![Reason::blocked(
            Id::Approvals,
            "",
            "0 of 1 approval of the head"
        )]))
    );
}

#[test]
fn a_change_request_from_a_reviewer_without_write_access_still_blocks() {
    let snap = Snapshot {
        reviews: vec![Review {
            can_write: false,
            ..review("stranger", ReviewState::ChangesRequested)
        }],
        ..pr()
    };
    assert_eq!(
        floor(&snap, Mode::Ask),
        vec![Reason::blocked(
            Id::ChangesRequested,
            "stranger",
            "stranger requested changes"
        )]
    );
}

#[test]
fn an_unknown_head_waits_and_no_check_without_a_commit_counts() {
    let snap = Snapshot {
        head: String::new(),
        reviews: vec![Review {
            commit: String::new(),
            ..review("alice", ReviewState::Approved)
        }],
        checks: vec![check("ci", CheckState::Failed, true, "")],
        ..pr()
    };
    let rule = MergeRule {
        approvals: 1,
        ..rule(
            "Reviewed",
            Mode::Ask,
            vec![Condition::ChecksPassed(vec!["ci".into()])],
        )
    };
    assert_eq!(
        evaluate(&rule, &snap, &[]),
        Applies::Yes(Verdict::Blocked(vec![
            Reason::blocked(Id::ChecksPassed, "ci", "ci hasn't reported on the head"),
            Reason::waiting(Id::Head, "", "The head commit isn't known yet"),
        ]))
    );
    assert_eq!(
        floor(&snap, Mode::Automatic),
        vec![Reason::waiting(
            Id::Head,
            "",
            "The head commit isn't known yet"
        )]
    );
}

#[test]
fn a_required_check_failed_as_a_run_blocks_though_a_later_status_by_that_name_passed() {
    let status = |state| CommitCheck {
        kind: CheckKind::Status,
        ..check(" ci ", state, false, "h2")
    };
    let snap = Snapshot {
        checks: vec![
            check("ci", CheckState::Failed, true, "h2"),
            status(CheckState::Passed),
        ],
        ..pr()
    };
    assert_eq!(
        floor(&snap, Mode::Ask),
        vec![Reason::blocked(Id::RequiredChecks, "ci", "ci failed")]
    );
    let pending = Snapshot {
        checks: vec![
            check("ci", CheckState::Passed, true, "h2"),
            status(CheckState::Pending),
        ],
        ..pr()
    };
    assert_eq!(
        floor(&pending, Mode::Ask),
        vec![Reason::waiting(
            Id::RequiredChecks,
            "ci",
            "ci is still running"
        )]
    );
}

#[test]
fn a_required_check_name_is_trimmed() {
    let snap = Snapshot {
        checks: vec![check("  ci / test ", CheckState::Failed, true, "h2")],
        ..pr()
    };
    assert_eq!(
        floor(&snap, Mode::Ask),
        vec![Reason::blocked(
            Id::RequiredChecks,
            "ci / test",
            "ci / test failed"
        )]
    );
}

#[test]
fn an_open_pull_request_github_calls_a_draft_is_blocked_as_a_draft() {
    let snap = Snapshot {
        mergeable: Mergeable::Draft,
        ..pr()
    };
    assert_eq!(
        floor(&snap, Mode::Automatic),
        vec![Reason::blocked(Id::Draft, "", "Draft")]
    );
}
