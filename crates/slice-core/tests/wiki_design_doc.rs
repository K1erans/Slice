//! The setup file and the default questions in `docs/AUTO_WIKI.md`, read from the doc itself, so the doc and the
//! format can't drift apart.

use slice_core::wiki::setup::{self, DEFAULTS, DefaultId, ManagedPages, Updates};

const DOC: &str = include_str!("../../../docs/AUTO_WIKI.md");

/// The doc from the end of `heading`'s line.
fn after(heading: &str) -> &'static str {
    let at = DOC
        .find(&format!("\n{heading}\n"))
        .unwrap_or_else(|| panic!("the doc has {heading:?}"));
    &DOC[at + heading.len() + 2..]
}

fn example() -> &'static str {
    let rest = after("### Setup file");
    let start = rest.find("```yaml\n").expect("a yaml block") + "```yaml\n".len();
    let end = start + rest[start..].find("```").expect("the block ends");
    &rest[start..end]
}

#[test]
fn the_docs_setup_file_reads_as_written_and_round_trips() {
    let setup = setup::parse(example()).expect("the doc's example parses");
    assert_eq!(
        (setup.updates, setup.managed_pages),
        (Updates::AfterMerges, ManagedPages::Save)
    );
    assert_eq!(
        (setup.limits.pages_per_update, setup.limits.updates_per_day),
        (8, 6)
    );
    assert_eq!(setup.skip, ["vendor/**", "**/*.snap"]);
    assert_eq!(
        setup.off,
        [DefaultId::Dependencies, DefaultId::Troubleshooting]
    );
    assert_eq!(setup.groups[0].name, "Safety");
    assert_eq!(setup.groups[0].pages[0].title, "Merging safely");
    assert_eq!(setup.groups[0].pages[0].questions.len(), 2);
    assert_eq!(setup.instructions.len(), 2);
    assert_eq!(
        (setup.notes[0].by.as_str(), setup.notes[0].on.as_str()),
        ("kk", "2026-12-23")
    );

    let yaml = setup::to_yaml(&setup).unwrap();
    assert_eq!(setup::parse(&yaml), Ok(setup), "{yaml}");
}

#[test]
fn an_error_in_the_docs_setup_file_names_its_line() {
    let line = 1 + example()
        .lines()
        .position(|l| l.starts_with("skip:"))
        .unwrap();
    let error = setup::parse(&example().replace("skip:", "skips:")).unwrap_err();
    assert_eq!(
        (error.line, error.message.contains("unknown key `skips`")),
        (line, true),
        "{error}"
    );
}

#[test]
fn the_default_questions_are_the_docs_table() {
    let table: Vec<Vec<&str>> = after("### Default questions")
        .lines()
        .skip_while(|l| !l.starts_with('|'))
        .take_while(|l| l.starts_with('|'))
        .skip(2)
        .map(|row| row.trim_matches('|').split('|').map(str::trim).collect())
        .collect();
    let data: Vec<Vec<String>> = DEFAULTS
        .iter()
        .map(|d| {
            vec![
                d.title.unwrap_or("One page per main feature").to_owned(),
                d.group.to_owned(),
                d.questions.join(" "),
                d.included_when.to_owned(),
            ]
        })
        .collect();
    assert_eq!(data, table);
}
