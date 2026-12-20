//! The review settings file: missing, broken or valid, read from the default branch like the rules file.

use super::{BOT, NOW, VALID_RULES, file_body, read_all, serve, token};
use crate::github::{Error, Github};
use crate::read::Reader;
use crate::testing::FakeGithub;
use serde_json::{Value, json};
use slice_core::rules::{ParseError, ReviewSettings, SettingsFile, parse_settings};

const SETTINGS_AT_MAIN: &str = "/repos/o/r/contents/.github/slice-review.yml?ref=main";
const VALID: &str = "risk:\n  sensitive: [\"billing/**\"]\njev:\n  skip: [\"vendor/**\"]\nbots:\n  \"greptile-apps[bot]\": { find: \"Confidence score: {n}/5\" }\n";

/// What reading `o/r` makes of a settings file GitHub answers with `body`.
fn settings(body: Value) -> SettingsFile {
    let fake = FakeGithub::start();
    serve(&fake, Some(VALID_RULES), &[]);
    fake.route("GET", SETTINGS_AT_MAIN, 200, body);
    read_all(&fake).settings
}

fn broken(body: Value) -> ParseError {
    match settings(body) {
        SettingsFile::Broken(e) => e,
        other => panic!("expected a broken file, got {other:?}"),
    }
}

#[test]
fn a_missing_settings_file_is_missing() {
    let fake = FakeGithub::start();
    serve(&fake, Some(VALID_RULES), &[]);
    assert_eq!(read_all(&fake).settings, SettingsFile::Missing);
}

#[test]
fn a_valid_settings_file_is_parsed() {
    let want = parse_settings(VALID).expect("valid settings");
    assert_eq!(
        settings(file_body(VALID.as_bytes())),
        SettingsFile::Settings(want)
    );
}

#[test]
fn an_empty_or_whitespace_padded_settings_file_reads_as_written() {
    assert_eq!(
        settings(file_body(b"")),
        SettingsFile::Settings(ReviewSettings::default())
    );
    assert_eq!(
        settings(file_body(b"  \n\n# nothing yet\n\n")),
        SettingsFile::Settings(ReviewSettings::default())
    );
    let padded = format!("\n\n{VALID}\n\n   \n");
    assert_eq!(
        settings(file_body(padded.as_bytes())),
        SettingsFile::Settings(parse_settings(VALID).expect("valid"))
    );
}

#[test]
fn a_settings_file_with_a_mistake_is_broken_where_the_parser_says() {
    let text = "risk:\n  sensitive: [\"a/**\"]\nversion: 1\n";
    let want = parse_settings(text).expect_err("version isn't a settings key");
    assert_eq!(broken(file_body(text.as_bytes())), want);
    let malformed = "jev: [unclosed\n";
    let want = parse_settings(malformed).expect_err("not YAML");
    assert_eq!(broken(file_body(malformed.as_bytes())), want);
}

#[test]
fn a_settings_file_that_cant_be_used_is_broken_at_line_one_naming_it() {
    let at_line_one = |e: &ParseError| e.line == 1 && e.column == 1;
    let directory = broken(json!([{"type": "file", "name": "a.yml"}]));
    assert!(at_line_one(&directory), "{directory:?}");
    assert!(
        directory.message.contains("review settings file"),
        "{directory:?}"
    );
    let not_text = broken(file_body(&[0xff, 0xfe, 0x00, b'a']));
    assert!(at_line_one(&not_text), "{not_text:?}");
    assert!(not_text.message.contains("UTF-8"), "{not_text:?}");
}

#[test]
fn the_settings_file_is_read_from_the_default_branch_and_is_a_304_when_unchanged() {
    let fake = FakeGithub::start();
    serve(&fake, Some(VALID_RULES), &[]);
    fake.route(
        "GET",
        "/repos/o/r",
        200,
        json!({"default_branch": "release/2"}),
    );
    let at = "/repos/o/r/contents/.github/slice-review.yml?ref=release%2F2";
    fake.route("GET", at, 200, file_body(VALID.as_bytes()));
    fake.route(
        "GET",
        "/repos/o/r/contents/.github/slice-merge.yml?ref=release%2F2",
        200,
        file_body(VALID_RULES.as_bytes()),
    );
    let gh = Github::new(&fake.url);
    let mut reader = Reader::new();
    let first = reader
        .repo(&gh, &token(), "o/r", BOT, NOW)
        .expect("first read");
    assert!(matches!(first.settings, SettingsFile::Settings(_)));
    fake.clear_requests();
    let second = reader
        .repo(&gh, &token(), "o/r", BOT, NOW + 60)
        .expect("second read");
    assert_eq!(second.settings, first.settings);
    let asked = fake.requests_to("GET", at);
    assert_eq!(asked.len(), 1);
    assert!(
        asked[0].header("if-none-match").is_some(),
        "a conditional GET"
    );
}

fn read_err(fake: &FakeGithub) -> Error {
    Reader::new()
        .repo(&Github::new(&fake.url), &token(), "o/r", BOT, NOW)
        .expect_err("the read fails")
}

#[test]
fn any_answer_but_404_for_the_settings_file_fails_the_read() {
    let fake = FakeGithub::start();
    serve(&fake, Some(VALID_RULES), &[]);
    fake.route(
        "GET",
        SETTINGS_AT_MAIN,
        500,
        json!({"message": "Server Error"}),
    );
    assert!(matches!(read_err(&fake), Error::Status { status: 500, .. }));
}
