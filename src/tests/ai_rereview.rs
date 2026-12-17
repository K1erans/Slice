//! Re-review state transitions: `ai::rereview` as a table, one row per kind of finding.
use crate::ai::{self, Finding, Source, State};
use crate::guide::Severity;
use crate::state::FileDiff;
use slice_core::harness::Harness;

fn finding(file: &str, start: u32, end: u32, title: &str, anchor: &str, state: State) -> Finding {
    Finding {
        id: ai::finding_id(file, title, anchor),
        file: file.into(),
        start,
        end,
        severity: Severity::ShouldFix,
        title: title.into(),
        body: format!("{title}, because."),
        source: Source {
            harness: Harness::Codex,
            model: None,
            reviewer: "Security".into(),
        },
        anchor: anchor.into(),
        state,
    }
}

/// The next commit: a header line pushes a.rs down one line, and b.rs's `check` became `verify`.
fn now() -> Vec<FileDiff> {
    vec![
        FileDiff::new(
            "a.rs",
            "@@ -1,3 +1,6 @@\n+// header\n fn a() {\n+    let key = amount;\n+    send(key);\n     done();\n }\n",
        ),
        FileDiff::new("b.rs", "@@ -0,0 +1,2 @@\n+fn b() {}\n+fn verify() {}\n"),
    ]
}

const KEY: &str = "    let key = amount;\n    send(key);";
const CHECK: &str = "fn check() {}";
const VERIFY: &str = "fn verify() {}";
const DONE: &str = "    done();";

#[test]
fn ai_rereview_transitions() {
    use State::*;
    // (row, previous, fresh this round, expected: (title, state, start) in order)
    type Row = (
        &'static str,
        Vec<Finding>,
        Vec<Finding>,
        Vec<(&'static str, State, u32)>,
    );
    let rows: Vec<Row> = vec![
        ("nothing at all", vec![], vec![], vec![]),
        (
            "open and found again comes back, with this round's lines",
            vec![finding("a.rs", 2, 3, "Shared key", KEY, Open)],
            vec![finding("a.rs", 3, 4, "Shared key", KEY, Open)],
            vec![("Shared key", Open, 3)],
        ),
        (
            "open and not found again was fixed",
            vec![finding("a.rs", 2, 3, "Shared key", KEY, Open)],
            vec![],
            vec![],
        ),
        (
            "dismissed and found again on the same code stays dismissed",
            vec![finding("a.rs", 2, 3, "Shared key", KEY, Dismissed)],
            vec![finding("a.rs", 3, 4, "Shared key", KEY, Open)],
            vec![("Shared key", Dismissed, 3)],
        ),
        (
            "dismissed and found again on changed code comes back open",
            vec![finding("b.rs", 2, 2, "Unchecked", CHECK, Dismissed)],
            vec![finding("b.rs", 2, 2, "unchecked ", VERIFY, Open)],
            vec![("unchecked ", Open, 2)],
        ),
        (
            "dismissed, not found again, code unchanged: stays dismissed where the code is now",
            vec![finding("a.rs", 2, 3, "Shared key", KEY, Dismissed)],
            vec![],
            vec![("Shared key", Dismissed, 3)],
        ),
        (
            "dismissed, not found again, code changed: gone",
            vec![finding("b.rs", 2, 2, "Unchecked", CHECK, Dismissed)],
            vec![],
            vec![],
        ),
        (
            "queued and found again stays queued, as it was worded, at the new lines",
            vec![finding("a.rs", 2, 3, "Shared key", KEY, Queued)],
            vec![finding("a.rs", 3, 4, "Shared key", KEY, Open)],
            vec![("Shared key", Queued, 3)],
        ),
        (
            "queued and not found again stays queued, even on code that is gone",
            vec![finding("b.rs", 2, 2, "Unchecked", CHECK, Queued)],
            vec![],
            vec![("Unchecked", Queued, 2)],
        ),
        (
            "two findings with one title each keep their own decision",
            vec![
                finding("a.rs", 2, 3, "Twice", KEY, Open),
                finding("a.rs", 4, 4, "Twice", DONE, Dismissed),
            ],
            vec![
                finding("a.rs", 5, 5, "Twice", DONE, Open),
                finding("a.rs", 3, 4, "Twice", KEY, Open),
            ],
            vec![("Twice", Open, 3), ("Twice", Dismissed, 5)],
        ),
        (
            "new findings are open, once each, after the earlier ones",
            vec![finding("a.rs", 2, 3, "Shared key", KEY, Dismissed)],
            vec![
                finding("b.rs", 2, 2, "New", VERIFY, Open),
                finding("b.rs", 2, 2, "New", VERIFY, Open),
            ],
            vec![("Shared key", Dismissed, 3), ("New", Open, 2)],
        ),
    ];
    for (row, previous, fresh, expected) in rows {
        let got = ai::rereview(&previous, fresh, &now());
        let got: Vec<(&str, State, u32)> = got
            .iter()
            .map(|f| (f.title.as_str(), f.state, f.start))
            .collect();
        assert_eq!(got, expected, "{row}");
    }

    // A queued finding keeps its id and wording, so the comment in the pending review still matches it.
    let queued = finding("a.rs", 2, 3, "Shared key", KEY, Queued);
    let mut reworded = finding("a.rs", 3, 4, "Shared key", KEY, Open);
    reworded.body = "Other words.".into();
    let got = ai::rereview(std::slice::from_ref(&queued), vec![reworded], &now());
    assert_eq!(got[0].id, queued.id);
    assert_eq!(got[0].body, queued.body);
    assert_eq!((got[0].start, got[0].end), (3, 4));
}

/// A finding the fresh round doesn't repeat never moves onto another copy of its code: it stays on its own lines
/// while they read the same, and with two copies elsewhere a dismissed one goes and a queued one keeps its lines.
#[test]
fn ai_rereview_never_moves_a_finding_onto_a_copy_of_its_code() {
    use State::*;
    // `done();` at line 2 (new) and at line 5 (where it always was).
    let copies = vec![FileDiff::new(
        "a.rs",
        "@@ -1,3 +1,6 @@\n+fn z() {\n+    done();\n+}\n fn a() {\n     done();\n }\n",
    )];
    for (row, previous, expected) in [
        (
            "dismissed, still on its own lines",
            finding("a.rs", 5, 5, "Done twice", DONE, Dismissed),
            Some(5),
        ),
        (
            "queued, still on its own lines",
            finding("a.rs", 5, 5, "Done twice", DONE, Queued),
            Some(5),
        ),
        (
            "dismissed, its lines gone, two copies elsewhere: gone",
            finding("a.rs", 9, 9, "Done twice", DONE, Dismissed),
            None,
        ),
        (
            "queued, its lines gone, two copies elsewhere: keeps its lines",
            finding("a.rs", 9, 9, "Done twice", DONE, Queued),
            Some(9),
        ),
    ] {
        let got = ai::rereview(&[previous], vec![], &copies);
        assert_eq!(got.first().map(|f| f.start), expected, "{row}");
    }
}
