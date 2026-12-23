use super::*;

/// The error's line and words.
fn refused(yaml: &str) -> (usize, String) {
    let error = parse(yaml).expect_err(yaml);
    (error.line, error.message)
}

#[test]
fn a_file_with_only_its_version_is_the_defaults() {
    let setup = parse("version: 1\n").unwrap();
    assert_eq!(setup, Setup::default());
    assert_eq!(
        (setup.limits.pages_per_update, setup.limits.updates_per_day),
        (8, 6)
    );
    assert_eq!(
        (setup.updates, setup.managed_pages),
        (Updates::AfterMerges, ManagedPages::Save)
    );
    assert_eq!(parse(&to_yaml(&setup).unwrap()), Ok(setup));
}

#[test]
fn awkward_text_reads_back_the_same() {
    let setup = Setup {
        updates: Updates::Weekly,
        managed_pages: ManagedPages::Ask,
        skip: vec!["**/*.snap".into()],
        off: vec![DefaultId::GettingStarted, DefaultId::Release],
        groups: vec![Group {
            name: "Safety: first".into(),
            pages: vec![OwnPage {
                title: "yes".into(),
                questions: vec![
                    "What's `#1`?\nAnd \"2\"?".into(),
                    "- 3".into(),
                    " 4 ".into(),
                ],
            }],
        }],
        instructions: vec!["null".into(), "Écris en français 🦀".into(), "a: b".into()],
        notes: vec![Note {
            text: "line one\n\n  line two\n".into(),
            by: "007".into(),
            on: "2024-02-29".into(),
        }],
        ..Setup::default()
    };
    let yaml = to_yaml(&setup).unwrap();
    assert_eq!(parse(&yaml), Ok(setup), "{yaml}");
}

#[test]
fn a_setup_the_parser_would_refuse_isnt_written() {
    let setup = Setup {
        limits: Limits {
            pages_per_update: 0,
            updates_per_day: 6,
        },
        ..Setup::default()
    };
    assert!(
        to_yaml(&setup)
            .unwrap_err()
            .contains("pages_per_update is from 1 to 40, not 0")
    );
}

#[test]
fn errors_name_their_line() {
    for (yaml, line, says) in [
        ("", 1, "the file is empty; it needs `version`"),
        (
            "# just a comment\n\n",
            1,
            "the file is empty; it needs `version`",
        ),
        ("updates: daily\n", 1, "missing key `version`"),
        ("version: 1\nupdate: daily\n", 2, "unknown key `update`"),
        (
            "version: 1\nupdates: hourly\n",
            2,
            "updates can't be `hourly`; use one of after_merges, daily, weekly, manual",
        ),
        (
            "version: 1\nmanaged_pages:\n",
            2,
            "managed_pages needs a value",
        ),
        (
            "version: 1\nlimits:\n  pages_per_update: 41\n",
            3,
            "pages_per_update is from 1 to 40, not 41",
        ),
        (
            "version: 1\nlimits: { updates_per_day: 0 }\n",
            2,
            "updates_per_day is from 1 to 24, not 0",
        ),
        (
            "version: 1\nlimits: { updates_per_day: -1 }\n",
            2,
            "updates_per_day must be a whole number 0 or more",
        ),
        (
            "version: 1\nlimits: { per_day: 1 }\n",
            2,
            "unknown key `per_day`",
        ),
        (
            "version: 1\nskip:\n  - vendor/**\n  - vendor/\n",
            4,
            "glob `vendor/` ends with a slash",
        ),
        ("version: 1\nskip: vendor\n", 2, "skip must be a list"),
        (
            "version: 1\ndefaults:\n  off: [overview, lore]\n",
            3,
            "can't be `lore`; use one of overview, getting-started",
        ),
        (
            "version: 1\ndefaults:\n  off:\n    - testing\n    - testing\n",
            5,
            "listed twice",
        ),
        (
            "version: 1\nsections:\n  - name: ' '\n    pages: []\n",
            3,
            "a section needs a name",
        ),
        (
            "version: 1\nsections:\n  - name: Safety\n    pages: []\n",
            4,
            "a section needs at least one page",
        ),
        (
            "version: 1\nsections:\n  - name: Safety\n",
            3,
            "missing key `pages`",
        ),
        (
            "version: 1\ninstructions:\n  - Be brief.\n  - ''\n",
            4,
            "an instruction can't be blank",
        ),
        (
            "version: 1\nnotes:\n  - text: Hi\n    by: kk\n    on: 2026-02-30\n",
            5,
            "`2026-02-30` isn't a date like 2026-12-23",
        ),
        (
            "version: 1\nnotes:\n  - text: Hi\n    by: kk\n    on: yesterday\n",
            5,
            "isn't a date",
        ),
        ("version: 1\nversion: 1\n", 2, "`version` appears twice"),
        ("version: one\n", 1, "version must be 1"),
        (
            "version: 2\nnew_key: 1\n",
            1,
            "unknown version 2; this Slice reads version 1",
        ),
        ("version: 1\nskip:\n\t- a\n", 3, "tabs can't indent YAML"),
    ] {
        let (at, message) = refused(yaml);
        assert!(message.contains(says), "{yaml:?}: {message:?}");
        assert_eq!(at, line, "{yaml:?}: {message:?}");
    }
}

#[test]
fn own_pages_need_a_linkable_title_of_their_own_and_a_question() {
    let page = |body: &str| format!("version: 1\nsections:\n  - name: A\n    pages:\n{body}");
    let two = "      - title: Merging safely\n        questions: [Why?]\n";
    for (yaml, line, says) in [
        (
            page("      - title: ''\n        questions: [Why?]\n"),
            5,
            "a page needs a title",
        ),
        (
            page("      - title: a | b\n        questions: [Why?]\n"),
            5,
            "can't contain [[, ]] or |",
        ),
        (
            page("      - title: Empty\n        questions: []\n"),
            6,
            "a page needs at least one question",
        ),
        (
            page("      - title: Blank\n        questions: ['']\n"),
            6,
            "a question can't be blank",
        ),
        (
            page(&two.repeat(2)),
            7,
            "two pages are titled `Merging safely`",
        ),
        (
            page(&format!(
                "{two}  - name: B\n    pages:\n      - title: merging-safely\n        questions: [Why?]\n"
            )),
            9,
            "two pages are titled `merging-safely`",
        ),
        (
            page(&format!("{two}  - name: ' a '\n    pages: []\n")),
            7,
            "two sections are named ` a `",
        ),
    ] {
        let (at, message) = refused(&yaml);
        assert!(message.contains(says), "{yaml}: {message:?}");
        assert_eq!(at, line, "{yaml}: {message:?}");
    }
}

#[test]
fn every_default_page_is_listed_once_under_a_known_group() {
    let ids: HashSet<DefaultId> = DEFAULTS.iter().map(|d| d.id).collect();
    assert_eq!(ids.len(), DEFAULTS.len());
    assert!(
        DEFAULTS
            .iter()
            .all(|d| crate::wiki::GROUPS.contains(&d.group) && !d.questions.is_empty())
    );
    let names: Vec<String> = DEFAULTS
        .iter()
        .map(|d| {
            serde_json::to_value(d.id)
                .unwrap()
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect();
    assert_eq!(
        names,
        [
            "overview",
            "getting-started",
            "architecture",
            "project-map",
            "features",
            "configuration",
            "dependencies",
            "decisions",
            "testing",
            "contributing",
            "release",
            "troubleshooting",
        ],
        "ids are in people's setup files: never rename one"
    );
}
