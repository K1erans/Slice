use super::*;
use crate::rules::risk;

fn ok(yaml: &str) -> ReviewSettings {
    parse_settings(yaml).unwrap_or_else(|e| panic!("{e}\n{yaml}"))
}

fn err(yaml: &str) -> ParseError {
    match parse_settings(yaml) {
        Ok(settings) => panic!("parsed: {settings:?}"),
        Err(e) => e,
    }
}

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

fn bot(login: &str, find: &str) -> BotTemplate {
    BotTemplate {
        login: login.into(),
        find: find.into(),
    }
}

const EXAMPLE: &str = r#"risk:
  sensitive: ["**/auth/**", "billing/**"]
jev:
  skip: ["vendor/**", "**/*.lock"]
bots:
  "greptile-apps[bot]": { find: "Confidence score: {n}/5" }
  coderabbitai[bot]:
    find: "Score {n}"
"#;

#[test]
fn the_example_reads_every_section_in_file_order() {
    assert_eq!(
        ok(EXAMPLE),
        ReviewSettings {
            sensitive: strings(&["**/auth/**", "billing/**"]),
            jev_skip: strings(&["vendor/**", "**/*.lock"]),
            bots: vec![
                bot("greptile-apps[bot]", "Confidence score: {n}/5"),
                bot("coderabbitai[bot]", "Score {n}"),
            ],
        }
    );
}

#[test]
fn an_empty_file_or_an_empty_mapping_is_the_built_in_defaults() {
    for yaml in [
        "",
        "\n\n",
        "# only a comment\n",
        "{}",
        "{}\n",
        "risk: {}\njev: {}\nbots: {}\n",
    ] {
        assert_eq!(ok(yaml), ReviewSettings::default(), "{yaml:?}");
    }
    let built_in = ReviewSettings::default();
    assert_eq!(built_in.sensitive, risk::defaults());
    assert!(built_in.jev_skip.is_empty() && built_in.bots.is_empty());
}

/// Only a file with nothing in it is empty: a key or value that reads "end of input", the library's words for an
/// empty file, is still an error, not the built-in defaults.
#[test]
fn a_key_or_value_reading_end_of_input_is_no_empty_file() {
    for yaml in [
        "end of input: 1\n",
        "risk:\n  sensitive: \"end of input\"\n",
        "jev:\n  skip: end of input\n",
    ] {
        assert!(parse_settings(yaml).is_err(), "{yaml:?}");
    }
}

#[test]
fn an_empty_sensitive_list_means_nothing_is_sensitive() {
    let s = ok("risk:\n  sensitive: []\n");
    assert!(s.sensitive.is_empty());
    assert!(s.jev_skip.is_empty());
    assert_eq!(ok("jev:\n  skip: []\n"), ReviewSettings::default());
}

#[test]
fn templates_are_found_by_login_trimmed_and_case_insensitive() {
    let s = ok(EXAMPLE);
    assert_eq!(
        s.template(" Greptile-Apps[Bot] "),
        Some("Confidence score: {n}/5")
    );
    assert_eq!(s.template("coderabbitai[bot]"), Some("Score {n}"));
    assert_eq!(s.template("someone-else"), None);
    assert_eq!(
        ReviewSettings::default().template("greptile-apps[bot]"),
        None
    );
}

#[test]
fn jev_skips_paths_matching_any_skip_glob() {
    let s = ok(EXAMPLE);
    assert!(s.jev_skips("vendor/lib/a.c"));
    assert!(s.jev_skips("app/Cargo.lock"));
    assert!(!s.jev_skips("src/main.rs"));
    assert!(!ReviewSettings::default().jev_skips("vendor/lib/a.c"));
}

#[test]
fn unknown_keys_are_errors_naming_their_line() {
    let cases = [
        ("version: 1\n", 1, "version"),
        ("risk:\n  sensitiv: []\n", 2, "sensitiv"),
        ("jev:\n  skip: []\n  only: []\n", 3, "only"),
        (
            "bots:\n  b:\n    find: \"Score {n}\"\n    at_least: 4\n",
            4,
            "at_least",
        ),
        ("risk: {}\nreviewers: []\n", 2, "reviewers"),
    ];
    for (yaml, line, key) in cases {
        let e = err(yaml);
        assert_eq!(e.line, line, "{yaml:?}: {e}");
        assert!(e.message.contains(key), "{yaml:?}: {e}");
        assert!(e.message.contains("unknown key"), "{yaml:?}: {e}");
    }
}

#[test]
fn a_key_with_a_multibyte_separator_is_an_error_naming_its_line() {
    for (yaml, line, key) in [
        ("risk:\n  sensitive–paths: []\n", 2, "sensitive–paths"),
        ("jev:\n  “skip”: []\n", 2, "skip"),
    ] {
        let e = err(yaml);
        assert_eq!(e.line, line, "{yaml:?}: {e}");
        assert!(e.message.contains(key), "{yaml:?}: {e}");
    }
}

#[test]
fn a_key_with_no_value_is_an_error_naming_its_line() {
    let cases = [
        ("risk:\n", 1, "risk"),
        ("risk:\n  sensitive:\n", 2, "sensitive"),
        ("jev: ~\n", 1, "jev"),
        ("jev:\n  skip:\n", 2, "skip"),
        ("bots:\n", 1, "bots"),
        (
            "bots:\n  \"greptile-apps[bot]\":\n",
            2,
            "greptile-apps[bot]",
        ),
        ("bots:\n  b: { find: }\n", 2, "find"),
    ];
    for (yaml, line, key) in cases {
        let e = err(yaml);
        assert_eq!(e.line, line, "{yaml:?}: {e}");
        assert!(e.message.contains(key), "{yaml:?}: {e}");
    }
}

#[test]
fn globs_are_checked_like_the_rules_files() {
    let cases = [
        ("risk:\n  sensitive: [\"auth/\"]\n", 2, "auth/**"),
        ("risk:\n  sensitive: [\"\"]\n", 2, "empty"),
        ("risk:\n  sensitive: [\"  \"]\n", 2, "empty"),
        (
            "jev:\n  skip:\n    - vendor/**\n    - /abs\n",
            4,
            "repository root",
        ),
        ("jev:\n  skip: [\"a//b\"]\n", 2, "a/b"),
    ];
    for (yaml, line, says) in cases {
        let e = err(yaml);
        assert_eq!(e.line, line, "{yaml:?}: {e}");
        assert!(e.message.contains(says), "{yaml:?}: {e}");
    }
}

#[test]
fn whitespace_padded_globs_and_logins_are_kept_as_written_and_still_work() {
    let s = ok("risk:\n  sensitive: [\" billing/** \"]\nbots:\n  \" b \": { find: \" {n}/5 \" }\n");
    assert_eq!(s.sensitive, [" billing/** "]);
    assert_eq!(s.template("b"), Some(" {n}/5 "));
}

#[test]
fn a_bot_template_needs_one_readable_n_and_text_around_it() {
    for find in [
        "Confidence score: /5",
        "{n}/{n}",
        "",
        "{n}",
        "**{n}**",
        "`{n}`/5",
    ] {
        let yaml = format!("bots:\n  b:\n    find: \"{find}\"\n");
        let e = err(&yaml);
        assert_eq!(e.line, 3, "{find:?}: {e}");
        assert!(e.message.contains("{n}"), "{find:?}: {e}");
    }
}

#[test]
fn a_bot_listed_twice_is_an_error_even_in_another_case() {
    let e = err("bots:\n  b: { find: \"Score {n}\" }\n  \" B \": { find: \"{n}/5\" }\n");
    assert_eq!(e.line, 3, "{e}");
    assert!(e.message.contains("twice"), "{e}");
    let e = err("bots:\n  b: { find: \"Score {n}\" }\n  b: { find: \"{n}/5\" }\n");
    assert_eq!(e.line, 3, "{e}");
    assert!(e.message.contains("twice"), "{e}");
}

#[test]
fn a_blank_bot_login_is_an_error() {
    let e = err("bots:\n  \" \": { find: \"Score {n}\" }\n");
    assert_eq!(e.line, 2, "{e}");
    assert!(e.message.contains("login"), "{e}");
}

#[test]
fn malformed_yaml_is_an_error_with_a_line() {
    for (yaml, line) in [
        ("risk: [\n", 1),
        ("risk:\n  sensitive: billing/**\n", 2),
        ("risk:\n\tsensitive: []\n", 2),
        ("- a\n- b\n", 1),
        ("risk: {}\n---\njev: {}\n", 2),
        ("risk: {}\nrisk: {}\n", 2),
    ] {
        let e = err(yaml);
        assert_eq!(e.line, line, "{yaml:?}: {e}");
        assert!(!e.message.is_empty());
    }
}

#[test]
fn a_huge_file_reads_or_fails_fast() {
    let globs: String = (0..5_000)
        .map(|i| format!("    - \"dir{i}/**\"\n"))
        .collect();
    let yaml = format!("risk:\n  sensitive:\n{globs}");
    let start = std::time::Instant::now();
    assert_eq!(ok(&yaml).sensitive.len(), 5_000);
    let bomb = "a: &a [x, x, x, x, x, x, x, x, x, x]\nb: &b [*a, *a, *a, *a, *a, *a, *a, *a, *a, *a]\n\
                c: &c [*b, *b, *b, *b, *b, *b, *b, *b, *b, *b]\nd: &d [*c, *c, *c, *c, *c, *c, *c, *c, *c, *c]\n\
                e: &e [*d, *d, *d, *d, *d, *d, *d, *d, *d, *d]\nf: [*e, *e, *e, *e, *e, *e, *e, *e, *e, *e]\n";
    assert!(parse_settings(bomb).is_err());
    assert!(start.elapsed() < std::time::Duration::from_secs(5));
}

#[test]
fn settings_round_trip_through_yaml() {
    let cases = [
        ReviewSettings::default(),
        ReviewSettings::NONE,
        ok(EXAMPLE),
        ReviewSettings {
            sensitive: strings(&["**/auth/**"]),
            jev_skip: vec![],
            bots: vec![bot(
                "it's \"quoted\": [bot]",
                "Score: {n} / 5 # not a comment",
            )],
        },
    ];
    for settings in cases {
        let yaml = settings_to_yaml(&settings).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(ok(&yaml), settings, "{yaml}");
    }
}

#[test]
fn the_built_in_defaults_write_an_empty_file() {
    let yaml = settings_to_yaml(&ReviewSettings::default()).unwrap();
    assert!(!yaml.contains("risk"), "{yaml}");
    let none = settings_to_yaml(&ReviewSettings::NONE).unwrap();
    assert!(none.contains("sensitive: []"), "{none}");
}

#[test]
fn settings_the_parser_refuses_are_not_written() {
    let bad = [
        ReviewSettings {
            sensitive: strings(&["auth/"]),
            ..ReviewSettings::default()
        },
        ReviewSettings {
            bots: vec![bot("b", "no number")],
            ..ReviewSettings::default()
        },
        ReviewSettings {
            bots: vec![bot("b", "Score {n}"), bot("B", "{n}/5")],
            ..ReviewSettings::default()
        },
    ];
    for settings in bad {
        assert!(settings_to_yaml(&settings).is_err(), "{settings:?}");
    }
}

#[test]
fn the_settings_in_force_are_the_files_or_the_built_in_defaults() {
    let file = SettingsFile::Settings(ok(EXAMPLE));
    assert_eq!(file.in_force(), &ok(EXAMPLE));
    assert_eq!(SettingsFile::Missing.in_force(), &ReviewSettings::default());
    let broken = SettingsFile::Broken(err("risk:\n"));
    assert_eq!(broken.in_force(), &ReviewSettings::default());
}

#[test]
fn slice_falls_back_to_the_devices_list_only_when_the_file_is_missing() {
    let device = strings(&["billing/**"]);
    assert_eq!(
        SettingsFile::Missing.or_device(device.clone()),
        SettingsFile::Settings(ReviewSettings {
            sensitive: device.clone(),
            jev_skip: vec![],
            bots: vec![],
        })
    );
    let file = SettingsFile::Settings(ok(EXAMPLE));
    assert_eq!(file.clone().or_device(device.clone()), file);
    let broken = SettingsFile::Broken(err("risk:\n"));
    assert_eq!(broken.clone().or_device(device), broken);
}

#[test]
fn a_document_that_is_only_null_is_the_built_in_defaults() {
    for yaml in [
        "---",
        "---\n",
        "--- # c\n",
        "# c\n---\n",
        "~",
        "null",
        "~\n",
        "--- ~\n",
        "---\n...\n",
    ] {
        assert_eq!(ok(yaml), ReviewSettings::default(), "{yaml:?}");
    }
}

#[test]
fn an_excluding_glob_gets_advice_for_this_file() {
    for yaml in ["risk:\n  sensitive: [\"!x\"]\n", "jev:\n  skip: [\"!x\"]\n"] {
        let e = parse_settings(yaml).unwrap_err();
        assert!(e.message.contains("starts with `!`"), "{e:?}");
        assert!(!e.message.contains("never_touches"), "{e:?}");
        assert!(e.message.contains("list only the paths to match"), "{e:?}");
    }
}
