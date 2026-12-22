use super::*;
use crate::rules::condition::{Authors, BotScore, Bound, JevStatement, Score};
use crate::rules::risk::Tier;
use std::time::{Duration, Instant};

fn ok(yaml: &str) -> MergeRules {
    parse(yaml, ParseOptions::default()).unwrap_or_else(|e| panic!("{e}"))
}

fn err(yaml: &str) -> ParseError {
    match parse(yaml, ParseOptions::default()) {
        Ok(rules) => panic!("parsed: {rules:?}"),
        Err(e) => e,
    }
}

fn round_trips(rules: &MergeRules) {
    let yaml = to_yaml(rules).unwrap();
    let options = ParseOptions {
        jev_automatic_allowed: true,
    };
    assert_eq!(
        &parse(&yaml, options).unwrap_or_else(|e| panic!("{e}\n{yaml}")),
        rules,
        "{yaml}"
    );
}

fn one_rule(when: &str) -> String {
    format!("version: 1\nrules:\n  - name: R\n    mode: ask\n    approvals: 1\n    when:\n{when}")
}

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

const EXAMPLE: &str = r#"version: 1
# Who may post Slice statuses (Slice / door) that rules rely on. Maintainers always count.
trusted: [kk]
rules:
  - name: Docs
    mode: automatic          # automatic | ask
    merge_method: squash     # squash | merge | rebase, limited to what the repository allows
    approvals: 0
    when:
      only_touches: ["docs/**", "**/*.md"]
  - name: Small refactors
    mode: ask
    approvals: 1
    when:
      only_touches: ["src/**"]
      never_touches: ["src/auth/**", "migrations/**"]
      lines_under: 250
      checks_passed: ["ci / test"]
      doors: two_way_only
      bot_score: { from: "greptile-apps[bot]", at_least: 4 }
      jev:
        - { statement: "makes no network calls", at_least: 0.9 }
"#;

#[test]
fn the_design_docs_example_parses_to_the_expected_rules_and_round_trips() {
    let rules = ok(EXAMPLE);
    let expected = MergeRules {
        version: 1,
        trusted: strings(&["kk"]),
        rules: vec![
            MergeRule {
                name: "Docs".into(),
                mode: Mode::Automatic,
                merge_method: Method::Squash,
                approvals: 0,
                conditions: vec![Condition::OnlyTouches(strings(&["docs/**", "**/*.md"]))],
            },
            MergeRule {
                name: "Small refactors".into(),
                mode: Mode::Ask,
                merge_method: Method::Squash,
                approvals: 1,
                conditions: vec![
                    Condition::OnlyTouches(strings(&["src/**"])),
                    Condition::NeverTouches(strings(&["src/auth/**", "migrations/**"])),
                    Condition::SizeUnder(250),
                    Condition::ChecksPassed(strings(&["ci / test"])),
                    Condition::TwoWayDoorsOnly,
                    Condition::BotScore(BotScore {
                        from: "greptile-apps[bot]".into(),
                        at_least: Score(4.0),
                    }),
                    Condition::Jev(vec![JevStatement {
                        statement: "makes no network calls".into(),
                        bound: Bound::AtLeast(Score(0.9)),
                    }]),
                ],
            },
        ],
    };
    assert_eq!(rules, expected);
    round_trips(&rules);
}

#[test]
fn every_condition_comes_out_in_key_order_whatever_the_file_order_and_round_trips() {
    let rules = ok(&one_rule(
        r#"      jev: [{ statement: "no network", at_least: 1 }]
      bot_score: { from: "bot", at_least: 4.5 }
      declared_door_matches: true
      doors: two_way_only
      checks_passed: [ci, lint]
      no_unresolved_threads: true
      approved_by: [Alice]
      risk_tier: [trivial, lite, full]
      lines_under: 250
      files_at_most: 20
      never_touches: ["src/auth/**"]
      only_touches: ["src/**", "docs/**"]
      touches: ["**/*.rs"]
      label_absent: [wip, do-not-ship]
      label: [easy, docs]
      head_branch: "deps/*"
      base_branch: main
      author: [kk, Bob]
"#,
    ));
    assert_eq!(
        rules.rules[0].conditions,
        vec![
            Condition::Author(Authors::List(strings(&["kk", "Bob"]))),
            Condition::BaseBranch("main".into()),
            Condition::BranchPattern("deps/*".into()),
            Condition::Label("easy".into()),
            Condition::Label("docs".into()),
            Condition::LabelAbsent("wip".into()),
            Condition::LabelAbsent("do-not-ship".into()),
            Condition::ChangedPaths(strings(&["**/*.rs"])),
            Condition::OnlyTouches(strings(&["src/**", "docs/**"])),
            Condition::NeverTouches(strings(&["src/auth/**"])),
            Condition::FilesAtMost(20),
            Condition::SizeUnder(250),
            Condition::RiskTier(vec![Tier::Trivial, Tier::Lite, Tier::Full]),
            Condition::ApprovedBy(strings(&["Alice"])),
            Condition::NoUnresolvedThreads,
            Condition::ChecksPassed(strings(&["ci", "lint"])),
            Condition::TwoWayDoorsOnly,
            Condition::DeclaredDoorMatches,
            Condition::BotScore(BotScore {
                from: "bot".into(),
                at_least: Score(4.5),
            }),
            Condition::Jev(vec![JevStatement {
                statement: "no network".into(),
                bound: Bound::AtLeast(Score(1.0)),
            }]),
        ]
    );
    round_trips(&rules);
}

#[test]
fn a_minimal_file_takes_the_defaults() {
    let rules = ok("version: 1\nrules:\n  - name: Any\n    mode: automatic\n    approvals: 2\n");
    assert_eq!(
        rules,
        MergeRules {
            version: 1,
            trusted: vec![],
            rules: vec![MergeRule {
                name: "Any".into(),
                mode: Mode::Automatic,
                merge_method: Method::Squash,
                approvals: 2,
                conditions: vec![],
            }],
        }
    );
    round_trips(&rules);
}

#[test]
fn a_rule_without_when_and_an_empty_rules_list_are_allowed() {
    let rules = ok(
        "version: 1\nrules:\n  - name: A\n    mode: ask\n    merge_method: rebase\n    approvals: 0\n",
    );
    assert_eq!(rules.rules[0].conditions, vec![]);
    assert_eq!(rules.rules[0].merge_method, Method::Rebase);
    round_trips(&rules);
    assert_eq!(ok("version: 1\nrules: []\n").rules, vec![]);
    round_trips(&ok("version: 1\nrules: []\n"));
}

#[test]
fn whitespace_padded_values_and_mixed_case_logins_are_kept_as_written() {
    let rules = ok(&one_rule(
        "      touches: [\"  docs/** \"]\n      author: [KK]\n",
    ));
    assert_eq!(
        rules.rules[0].conditions,
        vec![
            Condition::Author(Authors::List(strings(&["KK"]))),
            Condition::ChangedPaths(strings(&["  docs/** "])),
        ]
    );
    round_trips(&rules);
}

#[test]
fn text_that_needs_quoting_round_trips() {
    let rules = MergeRules {
        version: 1,
        trusted: strings(&["yes", "1", "a: b", "# hash"]),
        rules: vec![MergeRule {
            name: " Docs: \"quoted\" #1\n".into(),
            mode: Mode::Ask,
            merge_method: Method::Merge,
            approvals: 3,
            conditions: vec![
                Condition::Label("null".into()),
                Condition::ChecksPassed(strings(&["ci / test", "true", "~"])),
                Condition::BotScore(BotScore {
                    from: "it's \"greptile\": [bot] #1".into(),
                    at_least: Score(0.1),
                }),
            ],
        }],
    };
    round_trips(&rules);
}

#[test]
fn an_unknown_key_names_its_line_wherever_it_is() {
    let e = err("version: 1\nrules: []\nrulez: []\n");
    assert_eq!(e.line, 3);
    assert!(e.message.contains("unknown key `rulez`"), "{e}");

    let e = err("version: 1\nrules:\n  - name: A\n    mode: ask\n    approvals: 0\n    whne: {}\n");
    assert_eq!(e.line, 6);
    assert!(e.message.contains("unknown key `whne`"), "{e}");

    let e = err(&one_rule("      lines_under: 2\n      touchez: [a]\n"));
    assert_eq!(e.line, 8);
    assert!(e.message.contains("touchez"), "{e}");

    let e = err(&one_rule(
        "      bot_score:\n        from: b\n        at_least: 1\n        at_most: 2\n",
    ));
    assert_eq!(e.line, 10);

    let e = err(&one_rule(
        "      jev:\n        - statement: s\n          at_least: 0.5\n          model: x\n",
    ));
    assert_eq!(e.line, 10);
}

#[test]
fn a_key_with_a_multibyte_separator_is_an_error_naming_its_line() {
    let e = err(
        "version: 1\nrules:\n  - name: A\n    mode: ask\n    approvals: 0\n    risk–tier: lite\n",
    );
    assert_eq!(e.line, 6);
    assert!(e.message.contains("risk–tier"), "{e}");

    let e = err(&one_rule("      “touches”: [a]\n"));
    assert_eq!(e.line, 7);
    assert!(e.message.contains("touches"), "{e}");
}

#[test]
fn a_missing_field_names_its_line() {
    let e = err("version: 1\nrules:\n  - name: A\n    mode: ask\n");
    assert_eq!(e.line, 3);
    assert!(e.message.contains("approvals"), "{e}");

    let e = err("version: 1\nrules:\n  - name: A\n    approvals: 0\n");
    assert!(e.message.contains("mode"), "{e}");

    let e = err("version: 1\nrules:\n  - mode: ask\n    approvals: 0\n");
    assert!(e.message.contains("name"), "{e}");

    let e = err("version: 1\ntrusted: []\n");
    assert!(e.message.contains("rules"), "{e}");

    let e = err("rules: []\n");
    assert_eq!(e.line, 1);
    assert!(e.message.contains("version"), "{e}");

    let e = err(&one_rule("      bot_score: { from: b }\n"));
    assert_eq!(e.line, 7);
    assert!(e.message.contains("at_least"), "{e}");
}

#[test]
fn a_wrong_type_names_its_line() {
    let e = err("version: 1\nrules:\n  - name: A\n    mode: ask\n    approvals: lots\n");
    assert_eq!(e.line, 5);
    let e = err("version: 1\nrules:\n  - name: A\n    mode: ask\n    approvals: -1\n");
    assert_eq!(e.line, 5);
    let e = err("version: 1\nrules:\n  - name: A\n    mode: sometimes\n    approvals: 1\n");
    assert_eq!(e.line, 4);
    let e = err(
        "version: 1\nrules:\n  - name: A\n    mode: ask\n    merge_method: fast\n    approvals: 1\n",
    );
    assert_eq!(e.line, 5);
    let e = err(&one_rule("      risk_tier: [huge]\n"));
    assert_eq!(e.line, 7);
    let e = err(&one_rule("      lines_under: many\n"));
    assert_eq!(e.line, 7);
    let e = err(&one_rule("      doors: one_way\n"));
    assert_eq!(e.line, 7);
    let e = err("version: 1\nrules: {}\n");
    assert_eq!(e.line, 2);
    let e = err("version: 1\ntrusted: kk\nrules: []\n");
    assert_eq!(e.line, 2);
}

#[test]
fn an_unknown_version_names_its_line() {
    let e = err("# rules\nversion: 2\nrules: []\n");
    assert_eq!(e.line, 2);
    assert_eq!(e.message, "unknown version 2; this Slice reads version 1");
    // The version is checked before anything else, so a newer file's new keys don't hide it.
    let e = err("version: 3\nrules: []\nnew_thing: true\n");
    assert_eq!(e.message, "unknown version 3; this Slice reads version 1");
}

#[test]
fn a_bad_glob_names_its_line() {
    for glob in [
        "\"\"",
        "\"  \"",
        "/src/**",
        "a**",
        "src/**.rs",
        "src/[ab].rs",
        "src/{a,b}.rs",
        "src/a]",
    ] {
        let e = err(&one_rule(&format!(
            "      lines_under: 3\n      only_touches:\n        - docs/**\n        - {glob}\n"
        )));
        assert_eq!(e.line, 10, "{glob}: {e}");
        assert!(e.message.contains("glob"), "{glob}: {e}");
    }
    for key in ["touches", "never_touches"] {
        let e = err(&one_rule(&format!("      {key}: [\"/x\"]\n")));
        assert_eq!(e.line, 7, "{key}");
    }
    for key in ["base_branch", "head_branch"] {
        let e = err(&one_rule(&format!("      {key}: \"release/{{a,b}}\"\n")));
        assert_eq!(e.line, 7, "{key}");
    }
}

#[test]
fn an_empty_list_or_a_blank_entry_names_its_line() {
    for key in [
        "author",
        "label",
        "label_absent",
        "touches",
        "only_touches",
        "never_touches",
        "risk_tier",
        "approved_by",
        "checks_passed",
        "jev",
    ] {
        let e = err(&one_rule(&format!("      {key}: []\n")));
        assert_eq!(e.line, 7, "{key}: {e}");
        assert!(e.message.contains(key), "{key}: {e}");
    }
    for key in [
        "author",
        "label",
        "label_absent",
        "approved_by",
        "checks_passed",
    ] {
        let e = err(&one_rule(&format!("      {key}: [ok, \" \"]\n")));
        assert_eq!(e.line, 7, "{key}: {e}");
    }
    let e = err("version: 1\ntrusted: [kk, \"\"]\nrules: []\n");
    assert_eq!(e.line, 2);
}

#[test]
fn a_blank_or_duplicate_rule_name_names_its_line() {
    let e = err("version: 1\nrules:\n  - name: \"  \"\n    mode: ask\n    approvals: 0\n");
    assert_eq!(e.line, 3);
    let e = err(
        "version: 1\nrules:\n  - name: Docs\n    mode: ask\n    approvals: 0\n  - name: Docs\n    mode: automatic\n    approvals: 0\n",
    );
    assert_eq!(e.line, 6);
    assert!(e.message.contains("Docs"), "{e}");
}

#[test]
fn scores_must_be_finite_and_jev_minimums_within_zero_and_one() {
    for bad in [".nan", ".inf", "-.inf"] {
        let e = err(&one_rule(&format!(
            "      bot_score: {{ from: b, at_least: {bad} }}\n"
        )));
        assert_eq!(e.line, 7, "{bad}: {e}");
    }
    for bad in ["1.5", "-0.1", ".nan"] {
        let e = err(&one_rule(&format!(
            "      jev:\n        - {{ statement: s, at_least: {bad} }}\n"
        )));
        assert_eq!(e.line, 8, "{bad}: {e}");
    }
    let e = err(&one_rule(
        "      jev:\n        - { statement: \" \", at_least: 0.5 }\n",
    ));
    assert_eq!(e.line, 8);
    let e = err(&one_rule("      bot_score: { from: \"\", at_least: 1 }\n"));
    assert_eq!(e.line, 7);
}

#[test]
fn a_bot_template_under_bot_score_is_an_unknown_key_naming_its_line() {
    let e = err(&one_rule(
        "      lines_under: 3\n      bot_score:\n        from: b\n        find: \"Confidence score: {n}/5\"\n        at_least: 4\n",
    ));
    assert_eq!(e.line, 10);
    assert!(e.message.contains("unknown key `find`"), "{e}");
    let e = err(&one_rule(
        "      bot_score: { from: b, find: \"{n}/5\", at_least: 4 }\n",
    ));
    assert_eq!(e.line, 7);
    assert!(e.message.contains("find"), "{e}");
}

#[test]
fn a_saved_bot_score_with_a_template_still_loads() {
    let old = r#"{"from":"greptile-apps[bot]","find":"Confidence score: {n}/5","at_least":4.0}"#;
    let score: BotScore = serde_json::from_str(old).expect("an older rules.json entry");
    assert_eq!(
        score,
        BotScore {
            from: "greptile-apps[bot]".into(),
            at_least: Score(4.0),
        }
    );
}

#[test]
fn true_only_switches_refuse_false() {
    for key in ["no_unresolved_threads", "declared_door_matches"] {
        let e = err(&one_rule(&format!("      {key}: false\n")));
        assert_eq!(e.line, 7, "{key}: {e}");
        assert!(e.message.contains(key), "{key}: {e}");
    }
}

#[test]
fn personal_only_conditions_are_refused_in_the_shared_file() {
    for key in ["all_files_reviewed", "no_unpublished_comments"] {
        let e = err(&one_rule(&format!(
            "      lines_under: 3\n      {key}: true\n"
        )));
        assert_eq!(e.line, 8, "{key}");
        assert_eq!(
            e.message,
            format!("only personal Ask me rules can use {key}")
        );
    }
}

#[test]
fn a_jev_condition_parses_in_an_automatic_rule_unless_the_caller_refuses_it() {
    let yaml = "version: 1\nrules:\n  - name: A\n    mode: automatic\n    approvals: 0\n    when:\n      jev:\n        - { statement: s, at_most: 0.3 }\n";
    let rules = ok(yaml);
    assert_eq!(rules.rules[0].mode, Mode::Automatic);
    assert!(matches!(rules.rules[0].conditions[0], Condition::Jev(_)));
    let refused = ParseOptions {
        jev_automatic_allowed: false,
    };
    let e = parse(yaml, refused).unwrap_err();
    assert_eq!(e.line, 8);
    assert_eq!(e.message, "Jev conditions are allowed only in Ask me rules");
    // Ask me rules take Jev either way.
    assert!(parse(&yaml.replace("automatic", "ask"), refused).is_ok());
}

#[test]
fn empty_or_non_mapping_input_errs_on_line_one() {
    for yaml in [
        "",
        "   \n",
        "# only a comment\n",
        "- 1\n",
        "just text",
        "42",
    ] {
        let e = err(yaml);
        assert_eq!(e.line, 1, "{yaml:?}: {e}");
        assert!(!e.message.is_empty());
    }
}

/// A key or value reading "end of input" is no empty file: the error names it where it is.
#[test]
fn a_key_or_value_reading_end_of_input_is_no_empty_file() {
    for (yaml, line) in [
        ("version: 1\nrules: []\nend of input: 1\n", 3),
        ("version: 1\nrules: \"end of input\"\n", 2),
    ] {
        let e = err(yaml);
        assert!(!e.message.contains("empty"), "{yaml:?}: {e}");
        assert_eq!(e.line, line, "{yaml:?}: {e}");
    }
}

#[test]
fn errors_say_plain_english_without_the_position_or_a_snippet() {
    let e = err("version: 1\nrules: []\nrulez: []\n");
    assert!(!e.message.contains("line"), "{}", e.message);
    assert!(!e.message.contains('\n'), "{}", e.message);
    assert_eq!(e.to_string(), format!("line 3: {}", e.message));
    assert!(e.column > 0);
}

#[test]
fn crlf_line_endings_and_a_byte_order_mark_parse() {
    let yaml = format!("\u{feff}{}", EXAMPLE.replace('\n', "\r\n"));
    assert_eq!(ok(&yaml), ok(EXAMPLE));
    let e = err("\u{feff}version: 1\r\nrules: []\r\nrulez: 1\r\n");
    assert_eq!(e.line, 3);
}

#[test]
fn a_tab_used_for_indentation_errs_on_its_line() {
    let e = err("version: 1\nrules:\n\t- name: A\n");
    assert_eq!(e.line, 3);
}

#[test]
fn a_duplicate_key_errs_on_its_line() {
    let e = err("version: 1\nrules: []\nrules: []\n");
    assert_eq!(e.line, 3);
    assert!(e.message.contains("rules"), "{e}");
    assert!(!e.message.contains("Policy"), "{e}");
}

#[test]
fn a_thousand_rules_parse_in_under_five_seconds() {
    let mut yaml = String::from("version: 1\ntrusted: [kk]\nrules:\n");
    for i in 0..1000 {
        yaml.push_str(&format!(
            "  - name: Rule {i}\n    mode: ask\n    approvals: 1\n    when:\n      only_touches: [\"src/{i}/**\"]\n      label: [l{i}]\n"
        ));
    }
    let start = Instant::now();
    let rules = ok(&yaml);
    assert!(
        // Generous, so a loaded machine doesn't fail it; a quadratic parser would still miss by far.
        start.elapsed() < Duration::from_secs(5),
        "{:?}",
        start.elapsed()
    );
    assert_eq!(rules.rules.len(), 1000);
}

#[test]
fn an_alias_bomb_finishes_fast() {
    let mut yaml = String::from(
        "version: 1\nrules:\n  - name: A\n    mode: ask\n    approvals: 0\n    when:\n      touches: &a0 [x, x, x, x, x, x, x, x, x, x]\n",
    );
    for i in 1..10 {
        let refs = vec![format!("*a{}", i - 1); 10].join(", ");
        yaml.push_str(&format!("      label_absent: &a{i} [{refs}]\n"));
    }
    let start = Instant::now();
    let _ = parse(&yaml, ParseOptions::default());
    assert!(
        start.elapsed() < Duration::from_secs(5),
        "{:?}",
        start.elapsed()
    );

    // The same bomb under a key that takes a list of strings.
    let mut yaml =
        String::from("version: 1\ntrusted: &a0 [x, x, x, x, x, x, x, x, x, x]\nrules:\n");
    for i in 1..10 {
        let refs = vec![format!("*a{}", i - 1); 10].join(", ");
        yaml.push_str(&format!("  - &a{i} [{refs}]\n"));
    }
    let start = Instant::now();
    assert!(parse(&yaml, ParseOptions::default()).is_err());
    assert!(
        start.elapsed() < Duration::from_secs(5),
        "{:?}",
        start.elapsed()
    );
}

#[test]
fn a_plain_alias_reuses_its_anchor() {
    let rules = ok(
        "version: 1\nrules:\n  - name: A\n    mode: ask\n    approvals: 0\n    when:\n      touches: &docs [\"docs/**\"]\n      only_touches: *docs\n",
    );
    assert_eq!(
        rules.rules[0].conditions,
        vec![
            Condition::ChangedPaths(strings(&["docs/**"])),
            Condition::OnlyTouches(strings(&["docs/**"])),
        ]
    );
}

#[test]
fn to_yaml_names_the_rule_and_condition_it_cannot_spell() {
    let unspellable = [
        Condition::Author(Authors::Me),
        Condition::Author(Authors::Anyone),
        Condition::Draft(false),
        Condition::DeclaredDoor(None),
        Condition::AnyOneWay,
        Condition::DoorsDisagree,
        Condition::AllFilesReviewed,
        Condition::NoUnpublishedComments,
    ];
    for condition in unspellable {
        let rules = MergeRules {
            version: 1,
            trusted: vec![],
            rules: vec![MergeRule {
                name: "Mine".into(),
                mode: Mode::Ask,
                merge_method: Method::Squash,
                approvals: 0,
                conditions: vec![condition.clone()],
            }],
        };
        let e = to_yaml(&rules).unwrap_err();
        assert!(e.contains("Mine"), "{condition:?}: {e}");
        assert!(
            e.contains(&format!("{:?}", condition.id())),
            "{condition:?}: {e}"
        );
    }
}

#[test]
fn to_yaml_refuses_a_condition_kind_twice_in_one_rule() {
    let rules = MergeRules {
        version: 1,
        trusted: vec![],
        rules: vec![MergeRule {
            name: "Twice".into(),
            mode: Mode::Ask,
            merge_method: Method::Squash,
            approvals: 0,
            conditions: vec![
                Condition::BaseBranch("main".into()),
                Condition::BaseBranch("dev".into()),
            ],
        }],
    };
    let e = to_yaml(&rules).unwrap_err();
    assert!(e.contains("Twice"), "{e}");
}

fn automatic_rule(when: &str) -> String {
    format!(
        "version: 1\nrules:\n  - name: R\n    mode: automatic\n    approvals: 0\n    when:\n{when}"
    )
}

/// Globs that can match no path: each would quietly turn a condition off.
const NEVER_MATCH: [&str; 12] = [
    "migrations/",
    "src/auth/",
    "**/",
    "a/**/",
    "a//b",
    "./migrations/**",
    "src/./x",
    "..",
    "../x",
    "a/../b",
    "!docs/**",
    "~/x",
];

#[test]
fn a_glob_that_can_never_match_is_refused_on_its_line() {
    for glob in NEVER_MATCH {
        let e = err(&one_rule(&format!(
            "      lines_under: 3\n      never_touches:\n        - docs/**\n        - \"{glob}\"\n"
        )));
        assert_eq!(e.line, 10, "{glob}: {e}");
        assert!(e.message.contains(&format!("`{glob}`")), "{glob}: {e}");
    }
    for key in ["base_branch", "head_branch"] {
        let e = err(&one_rule(&format!("      {key}: \"release/\"\n")));
        assert_eq!(e.line, 7, "{key}: {e}");
    }
}

#[test]
fn a_trailing_slash_says_how_to_name_everything_under_the_folder() {
    let e = err(&one_rule("      never_touches: [\"migrations/\"]\n"));
    assert_eq!(
        e.message,
        "glob `migrations/` ends with a slash: write `migrations/**` for everything under the folder \
         (a bare name like `migrations` matches only a file of that name)"
    );
    let e = err(&one_rule("      never_touches: [\"**/\"]\n"));
    assert!(e.message.contains("write `**`"), "{e}");
    let e = err(&one_rule("      never_touches: [\"./migrations/**\"]\n"));
    assert!(e.message.contains("write `migrations/**`"), "{e}");
    let e = err(&one_rule("      never_touches: [\"a//b\"]\n"));
    assert!(e.message.contains("empty segment"), "{e}");
    let e = err(&one_rule("      never_touches: [\"!docs/**\"]\n"));
    assert!(e.message.contains("`!`"), "{e}");
}

#[test]
fn every_glob_that_can_match_is_still_accepted() {
    for glob in [
        "**",
        "*",
        "?",
        "migrations/**",
        "**/migrations",
        "**/Dockerfile",
        "Cargo.toml",
        "src/lib.rs",
        "src/**/*.rs",
        "**/*.md",
        ".github/**",
        "a.b/c..d",
        "src/auth.d",
        "x/.env.local",
        "...",
        "*.",
        "a/**/b",
        " src/** ",
        "dir name/with space*",
        "tilde~/x?",
        "bang!*",
    ] {
        let rules = ok(&one_rule(&format!("      never_touches: [\"{glob}\"]\n")));
        assert_eq!(
            rules.rules[0].conditions,
            vec![Condition::NeverTouches(vec![glob.to_string()])],
            "{glob}"
        );
    }
}

/// Bare names with no wildcard and no extension-like dot in their last segment (none, or only a leading one): a
/// folder or a file, the parser can't tell.
const FOLDER_OR_FILE: [&str; 13] = [
    ".github",
    ".circleci",
    ".env",
    "src/.config",
    "config/.secrets",
    "docs/.hidden",
    "migrations",
    "src/auth",
    "Dockerfile",
    "Makefile",
    "dir name/with space",
    "tilde~/x",
    "trailing.",
];

#[test]
fn a_bare_name_in_only_or_never_touches_is_refused_on_its_line_with_both_readings() {
    for key in ["only_touches", "never_touches"] {
        for glob in FOLDER_OR_FILE {
            let e = err(&one_rule(&format!(
                "      {key}:\n        - docs/**\n        - \"  {glob} \"\n"
            )));
            assert_eq!(e.line, 9, "{key} {glob}: {e}");
            assert_eq!(
                e.message,
                format!(
                    "glob `{glob}` could be a folder: write `{glob}/**` for everything in it, or `**/{glob}` for a \
                     file of that name"
                ),
                "{key} {glob}"
            );
        }
    }
}

#[test]
fn a_bare_name_is_still_a_file_name_in_touches() {
    for glob in FOLDER_OR_FILE {
        let rules = ok(&one_rule(&format!("      touches: [\"{glob}\"]\n")));
        assert_eq!(
            rules.rules[0].conditions,
            vec![Condition::ChangedPaths(vec![glob.to_string()])],
            "{glob}"
        );
    }
}

#[test]
fn a_glob_that_can_never_match_keeps_its_own_advice_over_the_folder_one() {
    let e = err(&one_rule("      only_touches: [\"migrations/\"]\n"));
    assert!(e.message.contains("ends with a slash"), "{e}");
    let e = err(&one_rule("      never_touches: [\"!migrations\"]\n"));
    assert!(e.message.contains("`!`"), "{e}");
}

#[test]
fn the_suggested_spellings_match_what_the_bare_name_could_mean() {
    use crate::rules::glob::glob;
    assert!(glob("migrations/**", "migrations/0042_drop_users.sql"));
    assert!(glob("src/auth/**", "src/auth/session.rs"));
    assert!(glob("**/Dockerfile", "Dockerfile"));
    assert!(glob("**/Dockerfile", "deploy/Dockerfile"));
    assert!(glob("**/migrations", "migrations"));
    assert!(!glob("**/Dockerfile", "Dockerfile.dev"));
}

/// The tear test's scenario: `never_touches: [migrations, src/auth]` kept neither folder out of an automatic merge.
#[test]
fn never_touches_with_bare_folder_names_no_longer_lets_an_automatic_rule_merge() {
    use crate::rules::{Changed, Mergeable, RulesFile, SettingsFile, Snapshot, Verdict, decide};
    let snap = Snapshot {
        author: "sam".into(),
        base: "main".into(),
        head_ref: "sam/x".into(),
        head: "4f2a9c1".into(),
        head_since: Some(1_000),
        mergeable: Mergeable::Clean,
        files: Some(vec![
            Changed {
                path: "migrations/0042_drop_users.sql".into(),
                added: 3,
                removed: 0,
            },
            Changed {
                path: "src/auth/session.rs".into(),
                added: 2,
                removed: 0,
            },
        ]),
        ..Snapshot::default()
    };
    let file = |globs: &str| match parse(
        &automatic_rule(&format!("      never_touches: [{globs}]\n")),
        ParseOptions::default(),
    ) {
        Ok(rules) => RulesFile::Rules(rules),
        Err(e) => RulesFile::Broken(e),
    };
    let broken = file("\"migrations\", \"src/auth\"");
    assert!(matches!(broken, RulesFile::Broken(_)), "{broken:?}");
    let shared = decide(&broken, &SettingsFile::Missing, &[], &snap)
        .shared
        .expect("a broken file blocks");
    assert!(
        matches!(shared.verdict, Verdict::Blocked(_)),
        "{:?}",
        shared.verdict
    );
    assert_eq!(
        decide(
            &file("\"migrations/**\", \"src/auth/**\""),
            &SettingsFile::Missing,
            &[],
            &snap
        )
        .shared,
        None
    );
}

/// rv1's scenario: `never_touches: [.circleci]` read as a file name, so a pull request changing
/// `.circleci/config.yml` merged automatically. Now the name is refused and the broken file blocks.
#[test]
fn never_touches_with_a_bare_dot_folder_no_longer_lets_an_automatic_rule_merge() {
    use crate::rules::{Changed, Mergeable, RulesFile, SettingsFile, Snapshot, Verdict, decide};
    for (folder, path) in [
        (".circleci", ".circleci/config.yml"),
        (".github", ".github/dependabot.yml"),
    ] {
        let snap = Snapshot {
            author: "sam".into(),
            base: "main".into(),
            head_ref: "sam/x".into(),
            head: "4f2a9c1".into(),
            head_since: Some(1_000),
            mergeable: Mergeable::Clean,
            files: Some(vec![Changed {
                path: path.into(),
                added: 1,
                removed: 0,
            }]),
            ..Snapshot::default()
        };
        let rules = match parse(
            &automatic_rule(&format!("      never_touches: [\"{folder}\"]\n")),
            ParseOptions::default(),
        ) {
            Ok(rules) => RulesFile::Rules(rules),
            Err(e) => RulesFile::Broken(e),
        };
        assert!(matches!(rules, RulesFile::Broken(_)), "{folder}: {rules:?}");
        let shared = decide(&rules, &SettingsFile::Missing, &[], &snap)
            .shared
            .expect("a broken file blocks");
        assert!(
            matches!(shared.verdict, Verdict::Blocked(_)),
            "{folder}: {:?}",
            shared.verdict
        );
    }
}

/// r1's scenario: an automatic rule meant to keep migrations out merged one because its glob could never match.
#[test]
fn a_never_touches_glob_that_cannot_match_no_longer_lets_an_automatic_rule_merge() {
    use crate::rules::{
        Changed, Mergeable, RulesFile, SettingsFile, Snapshot, Verdict, decide, parse,
    };
    let snap = Snapshot {
        author: "sam".into(),
        base: "main".into(),
        head_ref: "sam/drop".into(),
        head: "4f2a9c1".into(),
        head_since: Some(1_000),
        mergeable: Mergeable::Clean,
        files: Some(vec![Changed {
            path: "migrations/0042_drop_users.sql".into(),
            added: 3,
            removed: 0,
        }]),
        ..Snapshot::default()
    };
    let file = |glob: &str| match parse(
        &automatic_rule(&format!("      never_touches: [\"{glob}\"]\n")),
        ParseOptions::default(),
    ) {
        Ok(rules) => RulesFile::Rules(rules),
        Err(e) => RulesFile::Broken(e),
    };
    for glob in ["migrations/", "./migrations/**", "migrations//**", "**/"] {
        let file = file(glob);
        assert!(matches!(file, RulesFile::Broken(_)), "{glob} parsed");
        let shared = decide(&file, &SettingsFile::Missing, &[], &snap)
            .shared
            .expect("a broken file blocks");
        assert!(
            matches!(shared.verdict, Verdict::Blocked(_)),
            "{glob}: {:?}",
            shared.verdict
        );
    }
    // The right spelling keeps the rule off this pull request.
    assert_eq!(
        decide(&file("migrations/**"), &SettingsFile::Missing, &[], &snap).shared,
        None
    );
}

#[test]
fn a_when_key_with_no_value_names_its_line() {
    for (key, says) in [
        ("author", "author needs at least one login"),
        ("base_branch", "base_branch needs a glob"),
        ("head_branch", "head_branch needs a glob"),
        ("label", "label needs at least one label"),
        ("label_absent", "label_absent needs at least one label"),
        ("touches", "touches needs at least one glob"),
        ("only_touches", "only_touches needs at least one glob"),
        ("never_touches", "never_touches needs at least one glob"),
        ("files_at_most", "files_at_most needs a number"),
        ("lines_under", "lines_under needs a number"),
        ("risk_tier", "risk_tier needs at least one tier"),
        ("approved_by", "approved_by needs at least one login"),
        (
            "no_unresolved_threads",
            "no_unresolved_threads needs `true`",
        ),
        (
            "checks_passed",
            "checks_passed needs at least one check name",
        ),
        ("doors", "doors needs `two_way_only`"),
        (
            "declared_door_matches",
            "declared_door_matches needs `true`",
        ),
        ("bot_score", "bot_score needs `from` and `at_least`"),
        ("jev", "jev needs at least one statement"),
    ] {
        // Another condition first, so the line points at the key and not the start of `when`.
        let other = if key == "files_at_most" {
            "lines_under"
        } else {
            "files_at_most"
        };
        for null in ["", " ~", " null"] {
            let e = err(&one_rule(&format!(
                "      {other}: 9\n      {key}:{null}\n"
            )));
            assert_eq!(e.line, 8, "{key}:{null}: {e}");
            assert_eq!(e.message, says, "{key}:{null}");
        }
    }
}

#[test]
fn personal_only_keys_are_refused_even_with_no_value() {
    for key in ["all_files_reviewed", "no_unpublished_comments"] {
        for null in ["", " ~"] {
            let e = err(&one_rule(&format!(
                "      lines_under: 3\n      {key}:{null}\n"
            )));
            assert_eq!(e.line, 8, "{key}");
            assert_eq!(
                e.message,
                format!("only personal Ask me rules can use {key}")
            );
        }
    }
}

#[test]
fn a_when_with_nothing_under_it_is_an_error_on_its_line() {
    for when in [
        "    when:\n",
        "    when: ~\n",
        "    when: null\n",
        "    when: {}\n",
        "    when: {   }\n",
        "    when:\n      # only_touches: [\"docs/**\"]\n",
    ] {
        for mode in ["ask", "automatic"] {
            let e = err(&format!(
                "version: 1\nrules:\n  - name: R\n    mode: {mode}\n    approvals: 1\n{when}"
            ));
            assert_eq!(e.line, 6, "{when:?}: {e}");
            assert_eq!(
                e.message, "when needs conditions; leave it out to apply to every pull request",
                "{when:?}"
            );
        }
    }
    // The second rule's empty `when` names its own line.
    let e = err(
        "version: 1\nrules:\n  - name: A\n    mode: ask\n    approvals: 1\n    when:\n      lines_under: 3\n  - name: B\n    mode: ask\n    approvals: 1\n    when: {}\n",
    );
    assert_eq!(e.line, 11, "{e}");
}

/// The tear test's scenario: commenting out a docs-only rule's only condition made it merge a 400-line auth change.
#[test]
fn an_automatic_rule_with_its_conditions_commented_out_merges_nothing() {
    use crate::rules::{Changed, Mergeable, RulesFile, SettingsFile, Snapshot, Verdict, decide};
    let yaml = "version: 1\nrules:\n  - name: Docs\n    mode: automatic\n    approvals: 0\n    when:\n      # only_touches: [\"docs/**\"]\n";
    let file = match parse(yaml, ParseOptions::default()) {
        Ok(rules) => RulesFile::Rules(rules),
        Err(e) => RulesFile::Broken(e),
    };
    assert!(matches!(file, RulesFile::Broken(_)), "{file:?}");
    let snap = Snapshot {
        author: "sam".into(),
        base: "main".into(),
        head_ref: "sam/x".into(),
        head: "4f2a9c1".into(),
        head_since: Some(1_000),
        mergeable: Mergeable::Clean,
        files: Some(vec![Changed {
            path: "src/auth/login.rs".into(),
            added: 400,
            removed: 0,
        }]),
        ..Snapshot::default()
    };
    let shared = decide(&file, &SettingsFile::Missing, &[], &snap)
        .shared
        .expect("a broken file blocks");
    assert!(
        matches!(shared.verdict, Verdict::Blocked(_)),
        "{:?}",
        shared.verdict
    );
}

#[test]
fn library_wording_becomes_plain_english_and_keeps_line_and_column() {
    let rule = |approvals: &str, when: &str| {
        format!(
            "version: 1\nrules:\n  - name: R\n    mode: ask\n    approvals: {approvals}\n    when:\n{when}"
        )
    };
    let cases: Vec<(String, usize, &str)> = vec![
        (
            rule("-1", "      label: [x]\n"),
            5,
            "approvals must be a whole number 0 or more",
        ),
        (
            rule("1.5", "      label: [x]\n"),
            5,
            "approvals must be a whole number 0 or more",
        ),
        (
            rule("\"2\"", "      label: [x]\n"),
            5,
            "approvals must be a whole number 0 or more",
        ),
        (
            rule("4294967296", "      label: [x]\n"),
            5,
            "approvals must be a whole number 0 or more",
        ),
        (
            rule("1", "      files_at_most: -1\n"),
            7,
            "files_at_most must be a whole number 0 or more",
        ),
        (
            rule("1", "      lines_under: 2.5\n"),
            7,
            "lines_under must be a whole number 0 or more",
        ),
        (
            rule("1", "      bot_score: { from: b, at_least: \"4\" }\n"),
            7,
            "at_least must be a number",
        ),
        (
            rule("1", "      never_touches: src/**\n"),
            7,
            "never_touches must be a list",
        ),
        (
            rule("1", "      no_unresolved_threads: maybe\n"),
            7,
            "no_unresolved_threads must be true or false",
        ),
        (
            "version: 1\ntrusted: kk\nrules: []\n".into(),
            2,
            "trusted must be a list",
        ),
        ("version: 1\nrules: ~\n".into(), 2, "rules must be a list"),
        (
            "version: 1\nrules:\n  - name:\n    mode: ask\n    approvals: 0\n".into(),
            3,
            "name needs a value",
        ),
        (rule("1", "      author: [~]\n"), 7, "author needs a value"),
        ("version: \"1\"\nrules: []\n".into(), 1, "version must be 1"),
        (
            "version: 1\nrules: []\n---\nversion: 1\nrules: []\n".into(),
            3,
            "the file must hold one document; remove the second `---`",
        ),
    ];
    for (yaml, line, says) in cases {
        let e = err(&yaml);
        assert_eq!((e.line, e.message.as_str()), (line, says), "{yaml}");
        assert!(e.column > 0, "{yaml}: {e:?}");
    }
}

#[test]
fn duplicate_rule_names_compare_trimmed_and_ignoring_case() {
    for second in ["Docs", "docs", " DOCS ", "Docs  "] {
        let e = err(&format!(
            "version: 1\nrules:\n  - name: Docs\n    mode: ask\n    approvals: 0\n  - name: \"{second}\"\n    mode: ask\n    approvals: 0\n"
        ));
        assert_eq!(e.line, 6, "{second:?}");
        assert!(
            e.message.contains("names must be unique"),
            "{second:?}: {e}"
        );
    }
}

#[test]
fn a_repeated_risk_tier_is_an_error() {
    let e = err(&one_rule(
        "      lines_under: 3\n      risk_tier: [lite, full, Full]\n",
    ));
    assert_eq!(e.line, 8);
    let e = err(&one_rule(
        "      lines_under: 3\n      risk_tier: [full, lite, full]\n",
    ));
    assert_eq!(e.line, 8);
    assert_eq!(e.message, "risk_tier lists `full` twice");
}

#[test]
fn a_negative_bot_minimum_is_an_error() {
    let e = err(&one_rule(
        "      lines_under: 3\n      bot_score: { from: b, at_least: -5 }\n",
    ));
    assert_eq!(e.line, 8);
    assert_eq!(e.message, "a bot score minimum can't be below 0, not -5");
    ok(&one_rule("      bot_score: { from: b, at_least: 0 }\n"));
}

fn single(conditions: Vec<Condition>) -> MergeRules {
    MergeRules {
        version: 1,
        trusted: vec![],
        rules: vec![MergeRule {
            name: "Mine".into(),
            mode: Mode::Ask,
            merge_method: Method::Squash,
            approvals: 0,
            conditions,
        }],
    }
}

#[test]
fn to_yaml_refuses_what_parse_would_refuse_or_read_back_differently() {
    let mut cases = vec![
        MergeRules {
            version: 2,
            ..single(vec![])
        },
        single(vec![Condition::ChangedPaths(vec![])]),
        single(vec![Condition::Author(Authors::List(vec![]))]),
        single(vec![Condition::Jev(vec![])]),
        single(vec![Condition::RiskTier(vec![])]),
        single(vec![Condition::NeverTouches(strings(&["/abs"]))]),
        single(vec![Condition::NeverTouches(strings(&["migrations/"]))]),
        single(vec![Condition::NeverTouches(strings(&["migrations"]))]),
        single(vec![Condition::OnlyTouches(strings(&["src/auth"]))]),
        single(vec![Condition::BotScore(BotScore {
            from: "b".into(),
            at_least: Score(f64::NAN),
        })]),
        single(vec![Condition::BotScore(BotScore {
            from: " ".into(),
            at_least: Score(1.0),
        })]),
        single(vec![Condition::ApprovedBy(strings(&["kk", " "]))]),
        MergeRules {
            trusted: strings(&[""]),
            ..single(vec![])
        },
        single(vec![Condition::Jev(vec![JevStatement {
            statement: "s".into(),
            bound: Bound::AtLeast(Score(2.0)),
        }])]),
    ];
    let mut blank = single(vec![]);
    blank.rules[0].name = " ".into();
    cases.push(blank);
    let mut twice = single(vec![]);
    twice.rules.push(twice.rules[0].clone());
    cases.push(twice);
    for rules in cases {
        let e = to_yaml(&rules).expect_err(&format!("{rules:?}"));
        assert!(e.contains("line "), "{rules:?}: {e}");
    }
    // A Jev condition in an automatic rule is judged as the reader with Jev allowed judges it.
    let mut jev = single(vec![Condition::Jev(vec![JevStatement {
        statement: "s".into(),
        bound: Bound::AtLeast(Score(0.5)),
    }])]);
    jev.rules[0].mode = Mode::Automatic;
    round_trips(&jev);
}

#[test]
fn to_yaml_names_the_rule_when_its_conditions_are_out_of_the_files_order() {
    for conditions in [
        vec![Condition::SizeUnder(3), Condition::Label("a".into())],
        vec![
            Condition::Label("a".into()),
            Condition::LabelAbsent("b".into()),
            Condition::Label("c".into()),
        ],
    ] {
        let e = to_yaml(&single(conditions.clone())).expect_err(&format!("{conditions:?}"));
        assert!(e.contains("rule `Mine`"), "{e}");
        assert!(e.contains("order"), "{e}");
    }
    // Every value `to_yaml` accepts reads back equal.
    round_trips(&single(vec![
        Condition::Label("a".into()),
        Condition::Label("c".into()),
        Condition::LabelAbsent("b".into()),
        Condition::SizeUnder(3),
    ]));
}

#[test]
fn the_parsers_own_wording_never_reaches_the_reader() {
    let cases = [
        ("version: 1\nrules: [1]\n", "expected"),
        (
            &one_rule("      risk_tier: [Full]\n") as &str,
            "unknown variant",
        ),
        ("version: 1\nrules:\n\t- name: R\n", "tabs disallowed"),
        ("version: [1]\nrules: []\n", "must be text"),
        ("version: 1.5\nrules: []\n", "whole number"),
    ];
    for (yaml, library) in cases {
        let e = err(yaml);
        assert!(!e.message.contains(library), "{yaml:?} -> {e}");
    }
    assert_eq!(
        err("version: [1]\nrules: []\n").message,
        "version must be 1"
    );
    assert_eq!(
        err("version: 1.5\nrules: []\n").message,
        "version must be 1"
    );
    let tier = err(&one_rule("      risk_tier: [Full]\n"));
    assert!(tier.message.contains("`Full`"), "{tier}");
    assert!(tier.message.contains("trivial"), "{tier}");
}

#[test]
fn a_jev_statement_takes_at_most() {
    let rules = ok(&one_rule(
        "      jev:\n        - { statement: makes network calls, at_most: 0.3 }\n        - { statement: is tested, at_least: 0.7 }\n",
    ));
    assert_eq!(
        rules.rules[0].conditions,
        vec![Condition::Jev(vec![
            JevStatement {
                statement: "makes network calls".into(),
                bound: Bound::AtMost(Score(0.3)),
            },
            JevStatement {
                statement: "is tested".into(),
                bound: Bound::AtLeast(Score(0.7)),
            },
        ])]
    );
    for edge in ["0", "1", "0.0", "1.0"] {
        ok(&one_rule(&format!(
            "      jev:\n        - {{ statement: s, at_most: {edge} }}\n"
        )));
    }
}

#[test]
fn a_jev_statement_needs_exactly_one_of_at_least_and_at_most() {
    let e = err(&one_rule(
        "      jev:\n        - statement: s\n          at_least: 0.7\n          at_most: 0.3\n",
    ));
    assert_eq!(
        (e.line, e.message.as_str()),
        (
            10,
            "a Jev statement takes `at_least` or `at_most`, not both"
        )
    );
    let e = err(&one_rule("      jev:\n        - { statement: s }\n"));
    assert_eq!(
        (e.line, e.message.as_str()),
        (8, "a Jev statement needs `at_least` or `at_most`")
    );
    let e = err(&one_rule(
        "      jev:\n        - { statement: a, at_most: 0.3 }\n        - statement: b\n",
    ));
    assert_eq!(e.line, 9, "{e}");
}

#[test]
fn a_jev_maximum_is_a_finite_number_within_zero_and_one() {
    for (bad, message) in [
        ("1.5", "a Jev maximum is between 0 and 1, not 1.5"),
        ("-0.1", "a Jev maximum is between 0 and 1, not -0.1"),
        (".nan", "a score must be a number, not NaN"),
        (".inf", "a score must be a number, not inf"),
    ] {
        let e = err(&one_rule(&format!(
            "      jev:\n        - {{ statement: s, at_most: {bad} }}\n"
        )));
        assert_eq!((e.line, e.message.as_str()), (8, message), "{bad}");
    }
    let e = err(&one_rule(
        "      jev:\n        - { statement: s, at_most: \"0.3\" }\n",
    ));
    assert_eq!(e.line, 8, "{e}");
}

#[test]
fn to_yaml_writes_the_bound_that_is_set() {
    let rules = single(vec![Condition::Jev(vec![
        JevStatement {
            statement: "makes network calls".into(),
            bound: Bound::AtMost(Score(0.3)),
        },
        JevStatement {
            statement: "is tested".into(),
            bound: Bound::AtLeast(Score(0.7)),
        },
    ])]);
    let yaml = to_yaml(&rules).unwrap();
    assert!(yaml.contains("at_most: 0.3"), "{yaml}");
    assert!(yaml.contains("at_least: 0.7"), "{yaml}");
    assert_eq!(yaml.matches("at_most").count(), 1, "{yaml}");
    assert_eq!(yaml.matches("at_least").count(), 1, "{yaml}");
    round_trips(&rules);
    let bad = single(vec![Condition::Jev(vec![JevStatement {
        statement: "s".into(),
        bound: Bound::AtMost(Score(-1.0)),
    }])]);
    assert!(to_yaml(&bad).expect_err("out of range").contains("line "));
}

#[test]
fn a_saved_jev_statement_reads_back_with_its_bound() {
    let old = r#"{"statement":"makes no network calls","at_least":0.9}"#;
    assert_eq!(
        serde_json::from_str::<JevStatement>(old).unwrap(),
        JevStatement {
            statement: "makes no network calls".into(),
            bound: Bound::AtLeast(Score(0.9)),
        }
    );
    let new = JevStatement {
        statement: "makes network calls".into(),
        bound: Bound::AtMost(Score(0.3)),
    };
    let json = serde_json::to_string(&new).unwrap();
    assert_eq!(json, r#"{"statement":"makes network calls","at_most":0.3}"#);
    assert_eq!(serde_json::from_str::<JevStatement>(&json).unwrap(), new);
    assert!(serde_json::from_str::<JevStatement>(r#"{"statement":"s"}"#).is_err());
}
