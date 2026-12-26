//! Test placement (`--tests`): test files and test helpers leave the product chapters for one
//! folded "Tests" card at the end (`TestsMode::Last`), are left out of the guide altogether
//! (`TestsMode::Hide`), or stay inline in the chapters (`TestsMode::Inline`).
//!
//! Ported from `K1erans/guided-review`'s `src/core/guide-tests.ts` and `file-kind.ts`.

use super::{DiffRef, Guide, TestsMode};

const CODE_EXT: &[&str] = &[
    "js", "jsx", "ts", "tsx", "mjs", "cjs", "mts", "cts", "rb", "py", "go", "rs", "java", "kt",
    "kts", "swift", "cs", "fs", "ex", "exs", "php", "scala", "dart", "groovy", "clj", "cljs",
    "cljc", "lua", "erl", "hs", "ml", "jl", "r", "c", "cc", "cpp", "h", "hpp", "m", "mm", "vue",
    "svelte",
];

const TEST_FOLDERS: &[&str] = &[
    "__tests__",
    "__snapshots__",
    "__fixtures__",
    "__mocks__",
    "test",
    "tests",
    "spec",
    "e2e",
    "fixtures",
    "testdata",
    "testfixtures",
];

const SUPPORT_FOLDERS: &[&str] = &[
    "testing",
    "test-utils",
    "testutils",
    "test-helpers",
    "test_helpers",
    "testhelpers",
    "mocks",
    "stubs",
    "fakes",
];

const TESTS_LAST: &str = r#"The reviewer reads tests separately, after the guide. Put every test file (test and spec files,
files under test folders, snapshots, fixtures used only by tests) in ONE final section titled
"Tests", whose overview summarizes the concrete before/after evidence the tests assert (what
failed or was unchecked before vs. what passes now, as 1-3 short bullets or sentences, plus any
behavioral change left untested). Do not put test files in any other section, and keep the other
sections' overviews about the product code."#;

const TESTS_HIDE: &str = r#"The reviewer does not review tests. Put every test file (test and spec files, files under test
folders, snapshots, fixtures used only by tests) in ONE final section titled "Tests" with a
one-sentence overview. Keep the other sections' overviews about the product code and do not
describe the tests there."#;

/// The organizer's standing instruction for test placement, or `None` for `Inline`.
pub(crate) fn instruction(mode: TestsMode) -> Option<&'static str> {
    match mode {
        TestsMode::Last => Some(TESTS_LAST),
        TestsMode::Hide => Some(TESTS_HIDE),
        TestsMode::Inline => None,
    }
}

fn is_code_ext(ext: &str) -> bool {
    CODE_EXT.contains(&ext.to_ascii_lowercase().as_str())
}

fn is_test_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if lower.ends_with(".snap") && lower.len() > 5 {
        return true;
    }
    if lower == "conftest.py"
        || lower == "tests.py"
        || lower == "tests.rs"
        || (lower.starts_with("test_") && lower.ends_with(".py"))
    {
        return true;
    }
    if !lower.starts_with('.') && lower.contains(".stories.") {
        return true;
    }
    let parts: Vec<&str> = lower.split('.').collect();
    if parts.len() >= 3 && !lower.starts_with('.') {
        let ext = parts[parts.len() - 1];
        let marker = parts[parts.len() - 2];
        if is_code_ext(ext) && ["test", "spec", "cy", "e2e", "test-d"].contains(&marker) {
            return true;
        }
    }
    if parts.len() >= 2 && is_code_ext(parts[parts.len() - 1]) {
        let stem = &lower[..lower.len() - parts[parts.len() - 1].len() - 1];
        if (stem.len() > 5 && stem.ends_with("_test"))
            || (stem.len() > 6 && stem.ends_with("_tests"))
        {
            return true;
        }
    }
    false
}

/// Is `path` a test file, by its name or a test folder above it?
pub fn is_test_path(path: &str) -> bool {
    let mut segments: Vec<&str> = path.split('/').collect();
    let name = segments.pop().unwrap_or("");
    if is_test_name(name) {
        return true;
    }
    segments.iter().enumerate().any(|(i, seg)| {
        let lower = seg.to_ascii_lowercase();
        TEST_FOLDERS.contains(&lower.as_str())
            || lower.ends_with(".tests") && lower.len() > 6
            || lower.ends_with(".unittests") && lower.len() > 10
            || (i > 0
                && segments[i - 1] == "src"
                && seg.len() > 4
                && seg.ends_with("Test")
                && seg.starts_with(|c: char| c.is_ascii_lowercase()))
    })
}

fn is_support_name(name: &str) -> bool {
    // ^(?:fake|mock|stub)s?(?=[A-Z_.-])
    for prefix in ["fake", "mock", "stub"] {
        if let Some(rest) = name.strip_prefix(prefix) {
            let rest = rest.strip_prefix('s').unwrap_or(rest);
            if rest
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_uppercase() || matches!(c, '_' | '.' | '-'))
            {
                return true;
            }
        }
    }
    // \.(?:mock|fake|stub|fixture)s?\.[^.]+$
    if let Some((before_ext, ext)) = name.rsplit_once('.')
        && !ext.is_empty()
        && let Some((_, marker)) = before_ext.rsplit_once('.')
        && matches!(
            marker,
            "mock" | "mocks" | "fake" | "fakes" | "stub" | "stubs" | "fixture" | "fixtures"
        )
    {
        return true;
    }
    // ^(?:test|spec)[-_]?(?:utils?|helpers?|setup)\.
    for prefix in ["test", "spec"] {
        if let Some(rest) = name.strip_prefix(prefix) {
            let rest = rest
                .strip_prefix('-')
                .or_else(|| rest.strip_prefix('_'))
                .unwrap_or(rest);
            if ["util.", "utils.", "helper.", "helpers.", "setup."]
                .iter()
                .any(|s| rest.starts_with(s))
            {
                return true;
            }
        }
    }
    // ^(?:setupTests|(?:jest|vitest|karma|playwright)\.setup)\.
    if [
        "setupTests.",
        "jest.setup.",
        "vitest.setup.",
        "karma.setup.",
        "playwright.setup.",
    ]
    .iter()
    .any(|p| name.starts_with(p))
    {
        return true;
    }
    name == "conftest.py"
}

/// A test, or code that exists only to support tests (harnesses, fakes, mocks, test setup).
pub fn is_test_support_path(path: &str) -> bool {
    if is_test_path(path) {
        return true;
    }
    let mut segments: Vec<&str> = path.split('/').collect();
    let name = segments.pop().unwrap_or("");
    segments
        .iter()
        .any(|s| SUPPORT_FOLDERS.contains(&s.to_ascii_lowercase().as_str()))
        || is_support_name(name)
}

/// A section the organizer wrote for the tests themselves ("Tests", "Test coverage", …).
fn is_tests_title(title: &str) -> bool {
    let lower = title.trim().to_ascii_lowercase();
    let rest = if let Some(after_the) = lower.strip_prefix("the")
        && after_the.starts_with(char::is_whitespace)
    {
        after_the.trim_start()
    } else {
        lower.as_str()
    };
    const PREFIXES: &[&str] = &[
        "test coverage",
        "test suite",
        "test changes",
        "test harness",
        "testing",
        "tests",
        "test",
        "specs",
        "spec",
    ];
    PREFIXES.iter().any(|p| {
        rest.strip_prefix(p).is_some_and(|tail| {
            tail.chars()
                .next()
                .is_none_or(|c| !(c.is_ascii_alphanumeric() || c == '_'))
        })
    })
}

/// Applies `mode` to a parsed [`Guide`]. Never leaves a guide with zero chapters: a change
/// that touches only test files keeps its chapters where the organizer put them.
pub(crate) fn separate_tests(mut guide: Guide, mode: TestsMode) -> Guide {
    if mode == TestsMode::Inline {
        return guide;
    }
    let mut tests: Vec<DiffRef> = Vec::new();
    let mut tests_overview = String::new();
    let mut sections = Vec::with_capacity(guide.sections.len());
    for section in &guide.sections {
        let mut kept = Vec::new();
        let mut moved = Vec::new();
        for d in &section.diffs {
            if is_test_support_path(&d.file) {
                moved.push(d.clone());
            } else {
                kept.push(d.clone());
            }
        }
        tests.extend(moved);
        let all_tests = !section.diffs.is_empty() && kept.is_empty();
        if all_tests || (is_tests_title(&section.title) && kept.is_empty()) {
            if tests_overview.is_empty() && !section.overview.trim().is_empty() {
                tests_overview = section.overview.clone();
            }
            continue;
        }
        let mut next = section.clone();
        next.diffs = kept;
        sections.push(next);
    }

    let mut unplaced = Vec::with_capacity(guide.unplaced.len());
    for path in &guide.unplaced {
        if is_test_support_path(path) {
            tests.push(DiffRef {
                file: path.clone(),
                summary: String::new(),
            });
        } else {
            unplaced.push(path.clone());
        }
    }

    let has_non_test_files =
        sections.iter().any(|s| !s.diffs.is_empty()) || !unplaced.is_empty();
    if sections.is_empty() || (!tests.is_empty() && !has_non_test_files) {
        return guide;
    }

    guide.sections = sections;
    guide.unplaced = unplaced;
    if mode == TestsMode::Last && !tests.is_empty() {
        guide.tests = tests;
        guide.tests_overview = tests_overview;
    } else {
        guide.tests.clear();
        guide.tests_overview.clear();
    }
    guide
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::guide::Section;

    fn diff(file: &str) -> DiffRef {
        DiffRef {
            file: file.into(),
            summary: format!("summary for {file}"),
        }
    }

    fn section(title: &str, overview: &str, files: &[&str]) -> Section {
        Section {
            title: title.into(),
            overview: overview.into(),
            door: None,
            sketch: None,
            diffs: files.iter().map(|f| diff(f)).collect(),
            deep_read: None,
            role: None,
        }
    }

    fn sample_guide(sections: Vec<Section>, unplaced: &[&str]) -> Guide {
        Guide {
            title: "T".into(),
            intent: "I".into(),
            overview: None,
            sections,
            unplaced: unplaced.iter().map(|s| (*s).into()).collect(),
            tests: Vec::new(),
            tests_overview: String::new(),
            whiteboard: None,
            plan: None,
        }
    }

    #[test]
    fn recognizes_tests_and_test_support_without_false_positives() {
        for yes in [
            "src/a.test.ts",
            "src/a_test.go",
            "src/guide/format/tests.rs",
            "src/local/actions_tests.rs",
            "tests/integration.rs",
            "src/testing/harness.rs",
            "src/test-utils/clock.ts",
            "src/mocks/db.ts",
            "src/mockServer.ts",
            "src/fake_clock.rs",
            "src/stubs.ts",
            "src/client.mock.ts",
            "src/users.fixtures.json",
            "src/test-helpers.ts",
            "src/setupTests.ts",
            "vitest.setup.ts",
            "conftest.py",
        ] {
            assert!(is_test_support_path(yes), "expected test support: {yes}");
        }
        for no in [
            "src/app.rs",
            "src/latest.ts",
            "src/mockup.png",
            "src/mocking.ts",
            "src/test.rs",
            "src/contest.rs",
        ] {
            assert!(!is_test_support_path(no), "expected product file: {no}");
        }
    }

    #[test]
    fn recognizes_tests_section_titles() {
        for yes in [
            "Tests",
            "The test suite",
            "Test coverage: refunds",
            "Testing",
            "Specs and fixtures",
        ] {
            assert!(is_tests_title(yes), "expected tests title: {yes}");
        }
        for no in [
            "Testability improvements",
            "Speculative caching",
            "Core refund logic",
        ] {
            assert!(!is_tests_title(no), "expected non-tests title: {no}");
        }
    }

    #[test]
    fn last_moves_tests_and_support_to_tests_card_with_overview() {
        let g = sample_guide(
            vec![
                section("Core", "Product change", &["src/a.rs", "src/a.test.ts"]),
                section(
                    "Tests",
                    "Before: failed. After: passes.",
                    &["tests/b.rs", "src/fake_db.rs"],
                ),
            ],
            &["src/unplaced.rs", "src/client.mock.ts"],
        );
        let out = separate_tests(g, TestsMode::Last);
        assert_eq!(out.sections.len(), 1);
        assert_eq!(out.sections[0].title, "Core");
        assert_eq!(out.sections[0].diffs.len(), 1);
        assert_eq!(out.sections[0].diffs[0].file, "src/a.rs");
        assert_eq!(out.unplaced, vec!["src/unplaced.rs"]);
        assert_eq!(
            out.tests.iter().map(|d| d.file.as_str()).collect::<Vec<_>>(),
            vec!["src/a.test.ts", "tests/b.rs", "src/fake_db.rs", "src/client.mock.ts"]
        );
        assert_eq!(out.tests_overview, "Before: failed. After: passes.");
    }

    #[test]
    fn hide_drops_tests_from_chapters_unplaced_and_tests_card() {
        let g = sample_guide(
            vec![
                section("Core", "Product change", &["src/a.rs", "src/a.test.ts"]),
                section("Tests", "One sentence.", &["tests/b.rs"]),
            ],
            &["src/b.test.ts"],
        );
        let out = separate_tests(g, TestsMode::Hide);
        assert_eq!(out.sections.len(), 1);
        assert_eq!(out.sections[0].diffs.len(), 1);
        assert_eq!(out.sections[0].diffs[0].file, "src/a.rs");
        assert!(out.unplaced.is_empty());
        assert!(out.tests.is_empty());
        assert!(out.tests_overview.is_empty());
    }

    #[test]
    fn inline_keeps_guide_as_written() {
        let g = sample_guide(
            vec![section("Core", "Product change", &["src/a.rs", "src/a.test.ts"])],
            &["tests/b.rs"],
        );
        let out = separate_tests(g, TestsMode::Inline);
        assert_eq!(out.sections.len(), 1);
        assert_eq!(out.sections[0].diffs.len(), 2);
        assert_eq!(out.unplaced, vec!["tests/b.rs"]);
        assert!(out.tests.is_empty());
    }

    #[test]
    fn test_only_change_keeps_its_chapters() {
        let g = sample_guide(
            vec![section("Regression tests", "Covers edge cases", &["tests/a.rs"])],
            &[],
        );
        for mode in [TestsMode::Last, TestsMode::Hide] {
            let out = separate_tests(g.clone(), mode);
            assert_eq!(out.sections.len(), 1);
            assert_eq!(out.sections[0].diffs[0].file, "tests/a.rs");
            assert!(out.tests.is_empty());
        }

        // A prose-only context chapter does not count as remaining product files.
        let with_prose = sample_guide(
            vec![
                section("Context", "Background only", &[]),
                section("Tests", "Covers edge cases", &["tests/a.rs"]),
            ],
            &[],
        );
        for mode in [TestsMode::Last, TestsMode::Hide] {
            let out = separate_tests(with_prose.clone(), mode);
            assert_eq!(out.sections.len(), 2);
            assert_eq!(out.sections[1].diffs[0].file, "tests/a.rs");
            assert!(out.tests.is_empty());
        }

        // If unplaced holds a non-test file, separating tests still proceeds.
        let with_unplaced = sample_guide(
            vec![
                section("Context", "Background only", &[]),
                section("Tests", "Covers edge cases", &["tests/a.rs"]),
            ],
            &["src/app.rs"],
        );
        let hidden = separate_tests(with_unplaced, TestsMode::Hide);
        assert_eq!(hidden.sections.len(), 1);
        assert_eq!(hidden.unplaced, vec!["src/app.rs"]);
        assert!(hidden.tests.is_empty());
    }
}
