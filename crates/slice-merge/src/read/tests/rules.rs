//! The rules file: missing, broken or valid, read from the default branch.

use super::{VALID_RULES, file_body, read_all, serve};
use crate::testing::FakeGithub;
use serde_json::{Value, json};
use slice_core::rules::{ParseError, ParseOptions, RulesFile, parse};

#[test]
fn a_valid_rules_file_is_parsed() {
    let fake = FakeGithub::start();
    serve(&fake, Some(VALID_RULES), &[]);
    let want = parse(VALID_RULES, ParseOptions::default()).expect("valid rules");
    assert_eq!(read_all(&fake).rules, RulesFile::Rules(want));
}

#[test]
fn a_missing_rules_file_is_missing() {
    let fake = FakeGithub::start();
    serve(&fake, None, &[]);
    assert_eq!(read_all(&fake).rules, RulesFile::Missing);
}

#[test]
fn the_rules_file_is_read_from_the_default_branch_by_its_encoded_name() {
    let fake = FakeGithub::start();
    serve(&fake, None, &[]);
    fake.route(
        "GET",
        "/repos/o/r",
        200,
        json!({"default_branch": "release/2 ü&x"}),
    );
    fake.route(
        "GET",
        "/repos/o/r/contents/.github/slice-merge.yml?ref=release%2F2%20%C3%BC%26x",
        200,
        file_body(VALID_RULES.as_bytes()),
    );
    let read = read_all(&fake);
    assert_eq!(read.default_branch, "release/2 ü&x");
    assert!(matches!(read.rules, RulesFile::Rules(_)));
}

fn broken(body: Value) -> ParseError {
    let fake = FakeGithub::start();
    serve(&fake, None, &[]);
    fake.route(
        "GET",
        "/repos/o/r/contents/.github/slice-merge.yml?ref=main",
        200,
        body,
    );
    match read_all(&fake).rules {
        RulesFile::Broken(e) => e,
        other => panic!("expected a broken file, got {other:?}"),
    }
}

#[test]
fn a_rules_file_that_cant_be_used_is_broken_at_line_one() {
    let at_line_one = |e: &ParseError| e.line == 1 && e.column == 1 && !e.message.is_empty();
    let directory = broken(json!([{"type": "file", "name": "a.yml"}]));
    assert!(at_line_one(&directory), "{directory:?}");
    assert!(directory.message.contains("folder"), "{directory:?}");
    let symlink = broken(json!({"type": "symlink", "target": "x"}));
    assert!(at_line_one(&symlink), "{symlink:?}");
    let not_base64 =
        broken(json!({"type": "file", "encoding": "none", "size": 2_000_000, "content": ""}));
    assert!(at_line_one(&not_base64), "{not_base64:?}");
    let garbled = broken(json!({"type": "file", "encoding": "base64", "content": "!!!not base64"}));
    assert!(at_line_one(&garbled), "{garbled:?}");
    let not_text = broken(file_body(&[0xff, 0xfe, 0x00, b'a']));
    assert!(at_line_one(&not_text), "{not_text:?}");
    assert!(not_text.message.contains("UTF-8"), "{not_text:?}");
    let huge = broken(file_body("# padding\n".repeat(110_000).as_bytes()));
    assert!(at_line_one(&huge), "{huge:?}");
    assert!(huge.message.contains("1 MiB"), "{huge:?}");
}

#[test]
fn a_rules_file_with_a_mistake_is_broken_where_the_parser_says() {
    let text = "version: 1\nrules:\n  - name: R\n    mode: sometimes\n";
    let want = parse(text, ParseOptions::default()).expect_err("invalid");
    assert_eq!(broken(file_body(text.as_bytes())), want);
}
