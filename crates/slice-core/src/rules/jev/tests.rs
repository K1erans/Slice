use super::{
    Chunk, FileDiff, Judged, MAX_CHUNK_LINES, MAX_CODE, MODEL, cache_key, changed_ranges, check,
    chunks, judged_files, listed_patch, read_chunks, removed_chunks, request,
};
use crate::rules::condition::{Bound, Check, Id, JevStatement, Score};
use crate::rules::settings::parse_settings;
use crate::rules::snapshot::{ChunkScore, JevResult, JevState, Snapshot};
use crate::rules::verdict::{Reason, Severity};
use crate::rules::{
    Applies, Changed, Mergeable, ParseOptions, PrState, ReviewSettings, Verdict, evaluate, parse,
};

/// A stand-in for Jev on "makes no network calls": low for code that reaches for an HTTP client.
fn stand_in_jev(chunk: &Chunk) -> f64 {
    if chunk.text.contains("reqwest") {
        0.1
    } else {
        0.95
    }
}

fn scored(found: &[Chunk]) -> JevState {
    JevState::Scored(
        found
            .iter()
            .map(|c| ChunkScore {
                chunk: c.label(),
                score: stand_in_jev(c),
            })
            .collect(),
    )
}

fn statement(text: &str, at_least: f64) -> JevStatement {
    JevStatement {
        statement: text.into(),
        bound: Bound::AtLeast(Score(at_least)),
    }
}

fn at_most(text: &str, max: f64) -> JevStatement {
    JevStatement {
        statement: text.into(),
        bound: Bound::AtMost(Score(max)),
    }
}

/// One statement's result scoring each chunk `a.rs:<i>-<i>` with the score at `i`.
fn scores(text: &str, found: &[f64]) -> Snapshot {
    let found = found
        .iter()
        .enumerate()
        .map(|(i, &score)| ChunkScore {
            chunk: format!("a.rs:{i}-{i}"),
            score,
        })
        .collect();
    snap(vec![result(text, JevState::Scored(found))])
}

fn unmet_text(got: Check) -> String {
    match got {
        Check::Unmet(reason) => {
            assert_eq!(reason.severity, Severity::Blocked);
            reason.text
        }
        other => panic!("expected Unmet, got {other:?}"),
    }
}

fn result(text: &str, state: JevState) -> JevResult {
    JevResult {
        statement: text.into(),
        state,
    }
}

fn snap(jev: Vec<JevResult>) -> Snapshot {
    Snapshot {
        jev,
        ..Snapshot::default()
    }
}

fn spans(found: &[Chunk]) -> Vec<(usize, usize)> {
    found.iter().map(|c| (c.start, c.end)).collect()
}

const NET: &str = "makes no network calls";

/// Three blocks: lines 1-3, 5-7, 9-10.
const FILE: &str = "use std::fs;\nuse std::io;\nuse std::path;\n\nfn read() {\n    fs::read(\"a\");\n}\n\nfn fetch() {\n}";

// chunks

#[test]
fn a_changed_line_widens_to_its_blank_line_separated_block() {
    let found = chunks("src/a.rs", FILE, &[(6, 6)]);
    assert_eq!(
        found,
        vec![Chunk {
            path: "src/a.rs".into(),
            start: 5,
            end: 7,
            text: "fn read() {\n    fs::read(\"a\");\n}".into(),
            removed: false,
        }]
    );
    assert_eq!(found[0].label(), "src/a.rs:5-7");
}

#[test]
fn ranges_in_separate_blocks_give_separate_chunks_in_file_order() {
    let found = chunks("a.rs", FILE, &[(9, 9), (2, 2)]);
    assert_eq!(spans(&found), vec![(1, 3), (9, 10)]);
}

#[test]
fn ranges_in_the_same_block_merge_into_one_chunk() {
    let found = chunks("a.rs", FILE, &[(5, 5), (7, 7), (6, 6)]);
    assert_eq!(spans(&found), vec![(5, 7)]);
}

#[test]
fn a_range_spanning_a_blank_line_gives_one_chunk_over_both_blocks() {
    let found = chunks("a.rs", FILE, &[(3, 5)]);
    assert_eq!(spans(&found), vec![(1, 7)]);
    assert!(found[0].text.contains("\n\n"));
}

#[test]
fn a_range_that_only_covers_blank_lines_gives_no_chunk() {
    assert!(chunks("a.rs", FILE, &[(4, 4), (8, 8)]).is_empty());
    assert!(chunks("a.rs", "a\n   \n\t\nb", &[(2, 3)]).is_empty());
}

#[test]
fn blank_lines_at_a_ranges_edges_are_left_out() {
    let found = chunks("a.rs", FILE, &[(4, 6)]);
    assert_eq!(spans(&found), vec![(5, 7)]);
}

#[test]
fn whitespace_only_lines_count_as_blank() {
    let found = chunks("a.rs", "a\nb\n  \t\nc\nd", &[(4, 4)]);
    assert_eq!(spans(&found), vec![(4, 5)]);
}

#[test]
fn an_empty_file_or_no_changes_give_no_chunks() {
    assert!(chunks("a.rs", "", &[(1, 3)]).is_empty());
    assert!(chunks("a.rs", FILE, &[]).is_empty());
}

#[test]
fn ranges_past_the_end_are_clamped() {
    let found = chunks("a.rs", FILE, &[(9, 500)]);
    assert_eq!(spans(&found), vec![(9, 10)]);
    assert!(chunks("a.rs", FILE, &[(11, 20)]).is_empty());
    let huge = chunks("a.rs", FILE, &[(1, usize::MAX)]);
    assert_eq!(spans(&huge), vec![(1, 10)]);
}

#[test]
fn malformed_ranges_starting_at_zero_or_reversed_still_find_their_lines() {
    assert_eq!(spans(&chunks("a.rs", FILE, &[(0, 1)])), vec![(1, 3)]);
    assert_eq!(spans(&chunks("a.rs", FILE, &[(6, 5)])), vec![(5, 7)]);
}

#[test]
fn crlf_text_gives_the_same_chunks_without_carriage_returns() {
    let crlf = FILE.replace('\n', "\r\n");
    assert_eq!(
        chunks("a.rs", &crlf, &[(6, 6)]),
        chunks("a.rs", FILE, &[(6, 6)])
    );
    let blank_crlf = chunks("a.rs", "a\r\n\r\nb\r\n", &[(3, 3)]);
    assert_eq!(spans(&blank_crlf), vec![(3, 3)]);
    assert_eq!(blank_crlf[0].text, "b");
}

#[test]
fn a_trailing_newline_adds_no_line() {
    assert!(chunks("a.rs", "a\nb\n", &[(3, 3)]).is_empty());
}

#[test]
fn a_block_longer_than_the_cap_is_cut_into_a_window_around_the_change() {
    let text = (1..=500)
        .map(|i| format!("line {i}"))
        .collect::<Vec<_>>()
        .join("\n");
    let found = chunks("a.rs", &text, &[(250, 250)]);
    assert_eq!(found.len(), 1);
    let chunk = &found[0];
    assert_eq!(chunk.end - chunk.start + 1, MAX_CHUNK_LINES);
    assert!(chunk.start < 250 && 250 < chunk.end);
    assert!(chunk.text.starts_with(&format!("line {}\n", chunk.start)));
}

#[test]
fn a_long_block_never_drops_a_changed_line() {
    let text = (1..=1000)
        .map(|i| format!("line {i}"))
        .collect::<Vec<_>>()
        .join("\n");
    let changed = [(1, 1), (130, 140), (400, 700), (1000, 1000)];
    let found = chunks("a.rs", &text, &changed);
    for chunk in &found {
        assert!(
            chunk.end - chunk.start < MAX_CHUNK_LINES,
            "{}",
            chunk.label()
        );
    }
    for window in found.windows(2) {
        assert!(window[0].end < window[1].start, "windows overlap");
    }
    for &(from, to) in &changed {
        for line in from..=to {
            assert!(
                found.iter().any(|c| c.start <= line && line <= c.end),
                "line {line} dropped"
            );
        }
    }
}

#[test]
fn a_window_at_the_end_of_a_long_block_stays_full_size() {
    let text = (1..=300)
        .map(|i| format!("line {i}"))
        .collect::<Vec<_>>()
        .join("\n");
    let found = chunks("a.rs", &text, &[(299, 300)]);
    assert_eq!(spans(&found), vec![(300 - MAX_CHUNK_LINES + 1, 300)]);
}

// cache_key

#[test]
fn the_cache_key_is_hex_blake3_and_stable() {
    let key = cache_key(NET, "fn a() {}", "jev-1");
    assert_eq!(key.len(), 64);
    assert!(key.chars().all(|c| c.is_ascii_hexdigit()));
    assert_eq!(key, cache_key(NET, "fn a() {}", "jev-1"));
}

#[test]
fn the_cache_key_changes_with_each_field() {
    let key = cache_key(NET, "fn a() {}", "jev-1");
    assert_ne!(key, cache_key("x", "fn a() {}", "jev-1"));
    assert_ne!(key, cache_key(NET, "fn b() {}", "jev-1"));
    assert_ne!(key, cache_key(NET, "fn a() {}", "jev-2"));
}

#[test]
fn the_cache_key_keeps_field_boundaries() {
    assert_ne!(cache_key("ab", "c", "m"), cache_key("a", "bc", "m"));
    assert_ne!(cache_key("a", "", "bc"), cache_key("a", "b", "c"));
    assert_ne!(cache_key("", "", ""), cache_key("", "", " "));
}

// check

#[test]
fn passes_only_when_every_chunk_is_at_or_above_the_minimum() {
    let found = chunks("src/net.rs", FILE, &[(2, 2), (6, 6)]);
    let snapshot = snap(vec![result(NET, scored(&found))]);
    assert_eq!(
        check(&[statement(NET, 0.9)], &snapshot),
        Check::Holds("Jev: every chunk meets “makes no network calls”".into())
    );
    assert!(matches!(
        check(&[statement(NET, 0.95)], &snapshot),
        Check::Holds(_)
    ));
}

#[test]
fn a_chunk_under_the_minimum_blocks_naming_the_lowest_chunk_and_score() {
    let text = "use reqwest;\n\nfn a() {}\n\nfn b() {\n    reqwest::get(\"x\");\n}";
    let found = chunks("src/net.rs", text, &[(1, 1), (3, 3), (6, 6)]);
    let mut state = scored(&found);
    if let JevState::Scored(scores) = &mut state {
        scores[2].score = 0.05;
    }
    let got = check(&[statement(NET, 0.9)], &snap(vec![result(NET, state)]));
    assert_eq!(
        got,
        Check::Unmet(Reason {
            id: Id::Jev,
            severity: Severity::Blocked,
            evidence: "src/net.rs:5-7".into(),
            text: "“makes no network calls”: src/net.rs:5-7 scored 0.05, needs 0.9".into(),
        })
    );
}

#[test]
fn the_brief_example_reads_as_written() {
    let state = JevState::Scored(vec![ChunkScore {
        chunk: "src/net.rs:10-24".into(),
        score: 0.42,
    }]);
    let Check::Unmet(reason) = check(&[statement(NET, 0.9)], &snap(vec![result(NET, state)]))
    else {
        panic!("expected Unmet");
    };
    assert_eq!(
        reason.text,
        "“makes no network calls”: src/net.rs:10-24 scored 0.42, needs 0.9"
    );
}

#[test]
fn a_score_equal_to_the_minimum_holds() {
    let state = JevState::Scored(vec![ChunkScore {
        chunk: "a.rs:1-2".into(),
        score: 0.9,
    }]);
    assert!(matches!(
        check(&[statement(NET, 0.9)], &snap(vec![result(NET, state)])),
        Check::Holds(_)
    ));
}

#[test]
fn a_score_that_is_not_a_number_blocks() {
    let state = JevState::Scored(vec![
        ChunkScore {
            chunk: "a.rs:1-2".into(),
            score: 0.5,
        },
        ChunkScore {
            chunk: "a.rs:4-5".into(),
            score: f64::NAN,
        },
    ]);
    let Check::Unmet(reason) = check(&[statement(NET, 0.4)], &snap(vec![result(NET, state)]))
    else {
        panic!("expected Unmet");
    };
    assert_eq!(reason.severity, Severity::Blocked);
    assert_eq!(reason.evidence, "a.rs:4-5");
}

/// A deletion-only pull request whose removed lines nobody sent to Jev: nothing was scored, so nothing holds.
#[test]
fn a_statement_scored_on_no_chunk_blocks_because_jev_had_nothing_to_read() {
    let got = check(
        &[statement(NET, 0.9)],
        &snap(vec![result(NET, JevState::Scored(vec![]))]),
    );
    assert_eq!(
        got,
        Check::Unmet(Reason::blocked(
            Id::Jev,
            NET,
            "Jev has nothing to read for “makes no network calls”"
        ))
    );
}

#[test]
fn nothing_to_read_blocks_even_when_another_statement_passes() {
    let keeps = "keeps every auth check";
    let found = chunks("a.rs", FILE, &[(6, 6)]);
    let got = check(
        &[statement(NET, 0.9), statement(keeps, 0.9)],
        &snap(vec![
            result(NET, scored(&found)),
            result(keeps, JevState::Scored(vec![])),
        ]),
    );
    let Check::Unmet(reason) = got else {
        panic!("expected Unmet, got {got:?}");
    };
    assert_eq!(reason.severity, Severity::Blocked);
    assert_eq!(reason.evidence, keeps);
}

#[test]
fn too_many_changed_files_blocks_every_statement_whatever_jev_returned() {
    let found = chunks("a.rs", FILE, &[(6, 6)]);
    for jev in [
        vec![result(NET, scored(&found))],
        vec![result(NET, JevState::Pending)],
        vec![result(NET, JevState::Scored(vec![]))],
        vec![],
    ] {
        let s = Snapshot {
            files: None,
            too_many_files: true,
            ..snap(jev.clone())
        };
        assert_eq!(
            check(&[statement(NET, 0.9)], &s),
            Check::Unmet(Reason::blocked(
                Id::Jev,
                NET,
                "Too many changed files to read"
            )),
            "{jev:?}"
        );
    }
}

#[test]
fn too_many_files_counts_only_while_the_file_list_is_unknown() {
    let found = chunks("a.rs", FILE, &[(6, 6)]);
    let s = Snapshot {
        files: Some(vec![]),
        too_many_files: true,
        ..snap(vec![result(NET, scored(&found))])
    };
    assert!(matches!(check(&[statement(NET, 0.9)], &s), Check::Holds(_)));
    // Files unknown but not too many: Jev's results still count.
    let s = Snapshot {
        files: None,
        too_many_files: false,
        ..snap(vec![result(NET, scored(&found))])
    };
    assert!(matches!(check(&[statement(NET, 0.9)], &s), Check::Holds(_)));
}

// removed chunks

/// The old version of a file whose change deletes the check in `fn guard`.
const OLD: &str =
    "fn login() {\n    guard();\n    run();\n}\n\nfn guard() {\n    check_token();\n}";

#[test]
fn removed_lines_give_chunks_of_the_old_file_widened_like_added_ones() {
    let found = removed_chunks("src/auth.rs", OLD, &[(7, 7)]);
    assert_eq!(
        found,
        vec![Chunk {
            path: "src/auth.rs".into(),
            start: 6,
            end: 8,
            text: "fn guard() {\n    check_token();\n}".into(),
            removed: true,
        }]
    );
    assert_eq!(found[0].label(), "src/auth.rs:6-8 (removed)");
}

#[test]
fn removed_chunks_merge_split_and_clamp_as_added_chunks_do() {
    assert_eq!(
        spans(&removed_chunks("a.rs", OLD, &[(2, 2), (3, 3), (7, 7)])),
        vec![(1, 4), (6, 8)]
    );
    assert_eq!(
        spans(&removed_chunks("a.rs", OLD, &[(7, 900)])),
        vec![(6, 8)]
    );
    assert_eq!(removed_chunks("a.rs", OLD, &[(5, 5)]), vec![]);
    assert_eq!(removed_chunks("a.rs", "", &[(1, 300)]), vec![]);
    assert_eq!(removed_chunks("a.rs", OLD, &[]), vec![]);
    assert!(
        removed_chunks("a.rs", OLD, &[(1, 8)])
            .iter()
            .all(|c| c.removed && c.label().ends_with(" (removed)"))
    );
}

#[test]
fn a_long_removed_block_is_cut_into_windows_like_an_added_one() {
    let old: String = (1..=400).map(|i| format!("l{i}\n")).collect();
    let found = removed_chunks("a.rs", &old, &[(10, 10), (390, 390)]);
    assert_eq!(found.len(), 2);
    assert!(
        found
            .iter()
            .all(|c| c.end - c.start < MAX_CHUNK_LINES && c.removed)
    );
    assert_eq!(
        spans(&found),
        spans(&chunks("a.rs", &old, &[(10, 10), (390, 390)]))
    );
}

#[test]
fn an_added_chunks_label_has_no_removed_marker() {
    let found = chunks("a.rs", OLD, &[(7, 7)]);
    assert_eq!(found[0].label(), "a.rs:6-8");
    assert!(!found[0].removed);
}

#[test]
fn a_missing_result_waits_for_jev() {
    let got = check(&[statement(NET, 0.9)], &snap(vec![]));
    assert_eq!(
        got,
        Check::Unmet(Reason::waiting(
            Id::Jev,
            NET,
            "Jev hasn't scored “makes no network calls” yet"
        ))
    );
}

#[test]
fn a_pending_result_waits_for_jev() {
    let got = check(
        &[statement(NET, 0.9)],
        &snap(vec![result(NET, JevState::Pending)]),
    );
    assert_eq!(
        got,
        Check::Unmet(Reason::waiting(
            Id::Jev,
            NET,
            "Jev hasn't scored “makes no network calls” yet"
        ))
    );
}

#[test]
fn an_unavailable_result_waits_with_jevs_reason() {
    let why = "Jev isn't set up on the server";
    let got = check(
        &[statement(NET, 0.9)],
        &snap(vec![result(NET, JevState::Unavailable(why.into()))]),
    );
    assert_eq!(got, Check::Unmet(Reason::waiting(Id::Jev, NET, why)));
}

#[test]
fn a_result_counts_only_for_the_exact_statement() {
    let padded = format!(" {NET} ");
    for other in [padded.as_str(), "Makes no network calls"] {
        let state = JevState::Scored(vec![]);
        let got = check(&[statement(NET, 0.9)], &snap(vec![result(other, state)]));
        assert!(
            matches!(&got, Check::Unmet(r) if r.severity == Severity::Waiting),
            "{other:?}: {got:?}"
        );
    }
}

#[test]
fn of_duplicate_results_for_one_statement_the_last_counts() {
    let low = JevState::Scored(vec![ChunkScore {
        chunk: "a.rs:1-1".into(),
        score: 0.1,
    }]);
    let high = JevState::Scored(vec![ChunkScore {
        chunk: "a.rs:1-1".into(),
        score: 0.95,
    }]);
    let snapshot = snap(vec![result(NET, low.clone()), result(NET, high)]);
    assert!(matches!(
        check(&[statement(NET, 0.9)], &snapshot),
        Check::Holds(_)
    ));
    let snapshot = snap(vec![result(NET, JevState::Pending), result(NET, low)]);
    assert!(matches!(
        check(&[statement(NET, 0.9)], &snapshot),
        Check::Unmet(r) if r.severity == Severity::Blocked
    ));
}

#[test]
fn blocked_beats_waiting_across_statements() {
    let low = JevState::Scored(vec![ChunkScore {
        chunk: "a.rs:1-1".into(),
        score: 0.1,
    }]);
    let got = check(
        &[statement("first", 0.5), statement("second", 0.5)],
        &snap(vec![
            result("first", JevState::Pending),
            result("second", low),
        ]),
    );
    assert_eq!(
        got,
        Check::Unmet(Reason::blocked(
            Id::Jev,
            "a.rs:1-1",
            "“second”: a.rs:1-1 scored 0.1, needs 0.5"
        ))
    );
}

#[test]
fn the_first_failing_statement_in_rule_order_is_reported() {
    let low = |label: &str| {
        JevState::Scored(vec![ChunkScore {
            chunk: label.into(),
            score: 0.1,
        }])
    };
    let got = check(
        &[statement("first", 0.5), statement("second", 0.5)],
        &snap(vec![
            result("second", low("b.rs:1-1")),
            result("first", low("a.rs:1-1")),
        ]),
    );
    assert!(
        matches!(&got, Check::Unmet(r) if r.evidence == "a.rs:1-1"),
        "{got:?}"
    );
    let got = check(
        &[statement("first", 0.5), statement("second", 0.5)],
        &snap(vec![]),
    );
    assert!(
        matches!(&got, Check::Unmet(r) if r.text.contains("“first”")),
        "{got:?}"
    );
}

#[test]
fn several_statements_that_all_pass_hold_naming_each() {
    let ok = JevState::Scored(vec![ChunkScore {
        chunk: "a.rs:1-1".into(),
        score: 0.5,
    }]);
    let got = check(
        &[statement("first", 0.5), statement("second", 0.5)],
        &snap(vec![result("first", ok.clone()), result("second", ok)]),
    );
    assert_eq!(
        got,
        Check::Holds("Jev: every chunk meets “first” and “second”".into())
    );
}

#[test]
fn the_stand_in_jev_over_real_chunks_blocks_on_the_network_chunk() {
    let text = "fn pure() {\n    1 + 1\n}\n\nfn fetch() {\n    reqwest::get(\"x\");\n}\n";
    let found = chunks("src/net.rs", text, &[(2, 2), (6, 6)]);
    assert_eq!(spans(&found), vec![(1, 3), (5, 7)]);
    let got = check(
        &[statement(NET, 0.9)],
        &snap(vec![result(NET, scored(&found))]),
    );
    assert_eq!(
        got,
        Check::Unmet(Reason::blocked(
            Id::Jev,
            "src/net.rs:5-7",
            "“makes no network calls”: src/net.rs:5-7 scored 0.1, needs 0.9"
        ))
    );
}

#[test]
fn an_unreadable_file_blocks_naming_it() {
    let got = check(
        &[statement(NET, 0.9)],
        &snap(vec![result(
            NET,
            JevState::Unreadable("assets/logo.png".into()),
        )]),
    );
    assert_eq!(
        got,
        Check::Unmet(Reason::blocked(
            Id::Jev,
            "assets/logo.png",
            "Jev can't read assets/logo.png: leave it out with jev.skip in .github/slice-review.yml"
        ))
    );
}

const CALLS: &str = "makes network calls";

#[test]
fn at_most_holds_when_every_chunk_is_at_or_below_the_number() {
    assert_eq!(
        check(&[at_most(CALLS, 0.3)], &scores(CALLS, &[0.1, 0.3, 0.0])),
        Check::Holds("Jev: every chunk meets “makes network calls”".into())
    );
}

#[test]
fn at_most_blocks_naming_the_highest_chunk_and_score() {
    let got = check(
        &[at_most(CALLS, 0.3)],
        &scores(CALLS, &[0.1, 0.92, 0.5, 0.2]),
    );
    let Check::Unmet(reason) = got else {
        panic!("expected Unmet");
    };
    assert_eq!(
        reason,
        Reason {
            id: Id::Jev,
            severity: Severity::Blocked,
            evidence: "a.rs:1-1".into(),
            text: "“makes network calls”: a.rs:1-1 scored 0.92, must be at most 0.3".into(),
        }
    );
}

#[test]
fn the_at_most_example_reads_as_written() {
    let state = JevState::Scored(vec![ChunkScore {
        chunk: "src/net.rs:5-7".into(),
        score: 0.92,
    }]);
    assert_eq!(
        unmet_text(check(
            &[at_most(CALLS, 0.3)],
            &snap(vec![result(CALLS, state)])
        )),
        "“makes network calls”: src/net.rs:5-7 scored 0.92, must be at most 0.3"
    );
}

#[test]
fn a_not_a_number_score_fails_at_most_and_is_the_one_reported() {
    let got = check(
        &[at_most(CALLS, 0.3)],
        &scores(CALLS, &[0.99, f64::NAN, 0.1]),
    );
    let Check::Unmet(reason) = got else {
        panic!("expected Unmet");
    };
    assert_eq!(reason.evidence, "a.rs:1-1");
    assert_eq!(
        check(&[at_most(CALLS, 1.0)], &scores(CALLS, &[f64::NAN])),
        Check::Unmet(Reason::blocked(
            Id::Jev,
            "a.rs:0-0",
            "“makes network calls”: a.rs:0-0 scored NaN, must be at most 1",
        ))
    );
}

#[test]
fn at_least_still_names_the_lowest_and_counts_not_a_number_lowest() {
    assert_eq!(
        unmet_text(check(
            &[statement(NET, 0.5)],
            &scores(NET, &[0.9, 0.1, 0.4])
        )),
        "“makes no network calls”: a.rs:1-1 scored 0.1, needs 0.5"
    );
    let got = check(&[statement(NET, 0.0)], &scores(NET, &[0.0, f64::NAN, 0.0]));
    let Check::Unmet(reason) = got else {
        panic!("expected Unmet");
    };
    assert_eq!(reason.evidence, "a.rs:1-1");
}

#[test]
fn at_most_on_no_chunk_blocks_like_at_least() {
    assert_eq!(
        unmet_text(check(&[at_most(CALLS, 0.3)], &scores(CALLS, &[]))),
        "Jev has nothing to read for “makes network calls”"
    );
}

#[test]
fn at_least_and_at_most_statements_judge_together() {
    let snapshot = snap(vec![
        result(
            NET,
            JevState::Scored(vec![ChunkScore {
                chunk: "a.rs:1-2".into(),
                score: 0.9,
            }]),
        ),
        result(
            CALLS,
            JevState::Scored(vec![ChunkScore {
                chunk: "a.rs:1-2".into(),
                score: 0.6,
            }]),
        ),
    ]);
    assert_eq!(
        unmet_text(check(
            &[statement(NET, 0.7), at_most(CALLS, 0.3)],
            &snapshot
        )),
        "“makes network calls”: a.rs:1-2 scored 0.6, must be at most 0.3"
    );
    assert!(matches!(
        check(&[statement(NET, 0.7), at_most(CALLS, 0.6)], &snapshot),
        Check::Holds(_)
    ));
}

#[test]
fn of_equal_worst_scores_the_first_chunk_is_reported() {
    let got = check(&[at_most(CALLS, 0.3)], &scores(CALLS, &[0.1, 0.8, 0.8]));
    assert!(unmet_text(got).contains("a.rs:1-1"));
    let got = check(&[statement(NET, 0.5)], &scores(NET, &[0.9, 0.2, 0.2]));
    assert!(unmet_text(got).contains("a.rs:1-1"));
    let got = check(
        &[at_most(CALLS, 0.3)],
        &scores(CALLS, &[0.1, f64::NAN, f64::NAN]),
    );
    assert!(unmet_text(got).contains("a.rs:1-1"));
}

fn diff<'a>(path: &'a str, patch: Option<&'a str>) -> FileDiff<'a> {
    FileDiff {
        path,
        previous: None,
        patch,
    }
}

#[test]
fn changed_ranges_place_added_lines_in_the_new_file_and_removed_ones_in_the_old() {
    let a_patch = "@@ -1,3 +1,3 @@\n fn one() {\n-    0\n+    1\n }\n@@ -4,3 +4,3 @@\n \n fn two() {\n+    low()\n }";
    assert_eq!(
        changed_ranges(a_patch),
        Some((vec![(2, 2), (6, 6)], vec![]))
    );
    assert_eq!(
        changed_ranges(
            "@@ -10,2 +20,5 @@ fn x\n ctx\n+a\n+b\n-c\n+d\n\n+e\n\\ No newline at end of file"
        )
        .map(|(added, _)| added),
        Some(vec![(21, 23), (25, 25)])
    );
    assert_eq!(
        changed_ranges("@@ -10,4 +20,3 @@\n ctx\n-a\n-b\n+c\n ctx\n-d"),
        Some((vec![(21, 21)], vec![(14, 14)]))
    );
    // A hunk with no count; CRLF lines; text before the first hunk is ignored.
    assert_eq!(
        changed_ranges("+++ b/x\n@@ -1 +1 @@\r\n-a\r\n+b\r\n"),
        Some((vec![(1, 1)], vec![]))
    );
    assert_eq!(
        changed_ranges("@@ -1,2 +0,0 @@\n-a\n-b"),
        Some((vec![], vec![(1, 2)]))
    );
    // A malformed header: the patch can't be read.
    assert_eq!(changed_ranges("@@ -x +1 @@\n-a"), None);
    assert_eq!(
        changed_ranges("@@ nonsense @@\n+a\n@@ -1,1 +7,1 @@\n+b"),
        None
    );
    assert_eq!(
        changed_ranges("@@ -1 +99999999999999999999999 @@\n+a"),
        None
    );
    assert_eq!(changed_ranges(""), Some((vec![], vec![])));
}

/// The old version of a file whose change rewords `greet`, adds `farewell` and deletes the check in
/// `delete_account`.
const AUTH_OLD: &str = "use crate::user::User;\n\nfn greet(user: &User) -> String {\n    format!(\"Hi {}\", user.name)\n}\n\nfn delete_account(user: &User) {\n    if !user.has_permission(\"admin\") {\n        return;\n    }\n    erase(user);\n}\n";
const AUTH_NEW: &str = "use crate::user::User;\n\nfn greet(user: &User) -> String {\n    format!(\"Hello {}\", user.name)\n}\n\nfn farewell(user: &User) -> String {\n    format!(\"Bye {}\", user.name)\n}\n\nfn delete_account(user: &User) {\n    erase(user);\n}\n";
/// `git diff` from [`AUTH_OLD`] to [`AUTH_NEW`].
const AUTH_PATCH: &str = "@@ -1,12 +1,13 @@\n use crate::user::User;\n \n fn greet(user: &User) -> String {\n-    format!(\"Hi {}\", user.name)\n+    format!(\"Hello {}\", user.name)\n+}\n+\n+fn farewell(user: &User) -> String {\n+    format!(\"Bye {}\", user.name)\n }\n \n fn delete_account(user: &User) {\n-    if !user.has_permission(\"admin\") {\n-        return;\n-    }\n     erase(user);\n }";

#[test]
fn removed_lines_count_only_where_their_change_adds_no_code() {
    // `greet`'s line is replaced, so only its new version counts; the check is removed with nothing in its place.
    assert_eq!(
        changed_ranges(AUTH_PATCH),
        Some((vec![(4, 8)], vec![(8, 10)]))
    );
    // Added lines before the removed ones, or a `\` line between them, make one change all the same.
    assert_eq!(
        changed_ranges("@@ -1,2 +1 @@\n+x\n-a\n-b"),
        Some((vec![(1, 1)], vec![]))
    );
    assert_eq!(
        changed_ranges("@@ -1 +1 @@\n-a\n\\ No newline at end of file\n+a"),
        Some((vec![(1, 1)], vec![]))
    );
    // A line replaced by a blank one is only removed: a blank line holds no code to judge.
    assert_eq!(
        changed_ranges("@@ -1,3 +1,3 @@\r\n a\r\n-check();\r\n+  \r\n c\r\n"),
        Some((vec![(2, 2)], vec![(2, 2)]))
    );
}

/// The chunks of [`AUTH_PATCH`] read at `head1` and `merge0`, and every read in order.
fn auth_chunks() -> (Vec<Chunk>, Vec<String>) {
    let files = judged_files(
        [diff("src/auth.rs", Some(AUTH_PATCH))],
        &ReviewSettings::default(),
    )
    .unwrap();
    let mut asked = Vec::new();
    let read: Result<_, String> = read_chunks(&files, "head1", "merge0", |path, at| {
        asked.push(format!("{path}@{at}"));
        let text = if at == "head1" { AUTH_NEW } else { AUTH_OLD };
        Ok(Some(text.to_owned()))
    });
    (read.unwrap().unwrap(), asked)
}

#[test]
fn a_check_deleted_beside_new_code_is_judged_by_its_old_version() {
    let (found, asked) = auth_chunks();
    let labels: Vec<String> = found.iter().map(Chunk::label).collect();
    // The new code first, then the deleted check; `greet`'s old version isn't sent.
    assert_eq!(labels, ["src/auth.rs:3-9", "src/auth.rs:7-12 (removed)"]);
    assert!(found[1].text.contains("has_permission"));
    assert_eq!(asked, ["src/auth.rs@head1", "src/auth.rs@merge0"]);
}

#[test]
fn an_automatic_rule_holds_back_a_pull_request_that_deletes_a_check_beside_new_code() {
    let touches = "touches permission checks";
    let yaml = format!(
        "version: 1\nrules:\n  - name: Away from permissions\n    mode: automatic\n    approvals: 0\n    when:\n      \
         jev:\n        - {{ statement: {touches}, at_most: 0.3 }}\n"
    );
    let rules = parse(&yaml, ParseOptions::default()).unwrap();
    // A stand-in Jev: high for code that checks a permission.
    let scores = auth_chunks()
        .0
        .iter()
        .map(|c| ChunkScore {
            chunk: c.label(),
            score: if c.text.contains("has_permission") {
                0.9
            } else {
                0.05
            },
        })
        .collect();
    let snap = Snapshot {
        author: "carol".into(),
        base: "main".into(),
        head_ref: "feature".into(),
        head: "head1".into(),
        state: PrState::Open,
        mergeable: Mergeable::Clean,
        files: Some(vec![Changed {
            path: "src/auth.rs".into(),
            added: 5,
            removed: 4,
        }]),
        ..snap(vec![result(touches, JevState::Scored(scores))])
    };
    assert_eq!(
        evaluate(&rules.rules[0], &snap, &[], &ReviewSettings::NONE),
        Applies::Yes(Verdict::Blocked(vec![Reason::blocked(
            Id::Jev,
            "src/auth.rs:7-12 (removed)",
            "“touches permission checks”: src/auth.rs:7-12 (removed) scored 0.9, must be at most 0.3"
        )]))
    );
}

#[test]
fn files_are_picked_the_same_way_for_the_merge_app_and_slice() {
    let settings = parse_settings("jev:\n  skip: [\"gen/**\"]\n").unwrap();
    let files = [
        diff("Cargo.lock", Some("@@ -1 +1 @@\n-a\n+b")),
        diff("gen/api.rs", Some("@@ -1 +1 @@\n-a\n+b")),
        diff("app.min.js", Some("@@ -0,0 +1,2 @@\n+a\n+b")),
        FileDiff {
            path: "new.rs",
            previous: Some("gone.rs"),
            patch: Some("@@ -3,2 +2,0 @@\n-a\n-b"),
        },
        diff("mode.sh", Some("")),
        diff("gen/logo.png", None),
    ];
    assert_eq!(
        judged_files(files, &settings),
        Ok(vec![
            Judged {
                path: "app.min.js".into(),
                old_path: "app.min.js".into(),
                added: vec![(1, 2)],
                removed: vec![],
            },
            Judged {
                path: "new.rs".into(),
                old_path: "gone.rs".into(),
                added: vec![],
                removed: vec![(3, 4)],
            },
        ]),
        "lock files and jev.skip are left out, even without a patch; minified files are read; a mode-only change has \
         no lines; removed lines are read at the old path"
    );
    assert_eq!(
        judged_files([diff("logo.png", None)], &settings),
        Err("logo.png".to_owned()),
        "no patch: Jev can't read it"
    );
    assert_eq!(
        judged_files(
            [
                diff("a.rs", Some("@@ -0,0 +1 @@\n+a")),
                diff("b.rs", Some("@@ nonsense @@\n+a"))
            ],
            &settings
        ),
        Err("b.rs".to_owned())
    );
    assert_eq!(judged_files([], &settings), Ok(vec![]));
}

#[test]
fn a_rename_or_mode_change_with_no_line_changed_has_nothing_to_score() {
    // GitHub sends no patch for them; an empty one has no lines, so they are left out rather than unreadable.
    for status in ["renamed", "copied", "changed", "unchanged"] {
        assert_eq!(
            listed_patch(None, status, 0, 0),
            Some(String::new()),
            "{status}"
        );
    }
    // A binary or a diff too large to show stays without one: Jev can't read it.
    assert_eq!(listed_patch(None, "modified", 0, 0), None);
    assert_eq!(listed_patch(None, "added", 0, 0), None);
    assert_eq!(listed_patch(None, "renamed", 3, 0), None);
    assert_eq!(listed_patch(None, "renamed", 0, 1), None);
    assert_eq!(listed_patch(None, "", 0, 0), None);
    assert_eq!(
        listed_patch(Some("@@ -1 +1 @@\n-a\n+b"), "renamed", 1, 1),
        Some("@@ -1 +1 @@\n-a\n+b".into())
    );
    let settings = crate::rules::settings::ReviewSettings::default();
    let renamed = listed_patch(None, "renamed", 0, 0);
    let files = [FileDiff {
        path: "src/new_name.rs",
        previous: Some("src/old_name.rs"),
        patch: renamed.as_deref(),
    }];
    assert_eq!(judged_files(files, &settings), Ok(vec![]));
}

fn judged(
    path: &str,
    old_path: &str,
    added: &[(usize, usize)],
    removed: &[(usize, usize)],
) -> Judged {
    Judged {
        path: path.into(),
        old_path: old_path.into(),
        added: added.to_vec(),
        removed: removed.to_vec(),
    }
}

#[test]
fn chunks_come_from_the_head_or_from_what_was_removed_at_the_merge_base() {
    let files = [
        judged("net.rs", "net.rs", &[(2, 2)], &[]),
        judged("new.rs", "old.rs", &[], &[(1, 1)]),
        // A line replaced by a blank one: the blank line gives no chunk, the removed one is read.
        judged("blank.rs", "blank.rs", &[(2, 2)], &[(1, 1)]),
    ];
    let mut asked = Vec::new();
    let read: Result<_, String> = read_chunks(&files, "head1", "merge0", |path, at| {
        asked.push(format!("{path}@{at}"));
        Ok(Some(match path {
            "net.rs" => "fn a() {\n    send();\n}\n".into(),
            "blank.rs" => "x\n\n".into(),
            _ => "check();\n".into(),
        }))
    });
    let labels: Vec<String> = read.unwrap().unwrap().iter().map(Chunk::label).collect();
    assert_eq!(
        labels,
        [
            "net.rs:1-3",
            "old.rs:1-1 (removed)",
            "blank.rs:1-1 (removed)"
        ]
    );
    assert_eq!(
        asked,
        [
            "net.rs@head1",
            "old.rs@merge0",
            "blank.rs@head1",
            "blank.rs@merge0"
        ]
    );
    // GitHub has no text for the file: Unreadable with the path it was read at.
    let none: Result<_, String> = read_chunks(&files, "h", "b", |_, _| Ok(None));
    assert_eq!(none, Ok(Err("net.rs".to_owned())));
    let none: Result<_, String> = read_chunks(&files[1..], "h", "b", |_, _| Ok(None));
    assert_eq!(none, Ok(Err("old.rs".to_owned())));
    // A failed read is the caller's error, not a lasting verdict.
    let failed = read_chunks(&files, "h", "b", |_, _| {
        Err::<Option<String>, _>("HTTP 502")
    });
    assert_eq!(failed, Err("HTTP 502"));
    let empty: Result<_, String> = read_chunks(&[], "h", "b", |_, _| unreachable!());
    assert_eq!(empty, Ok(Ok(vec![])));
}

#[test]
fn a_chunk_longer_than_jev_reads_is_unreadable_never_cut() {
    let files = [judged("big.rs", "big.rs", &[(1, 1)], &[])];
    let long = "x".repeat(MAX_CODE + 1);
    let read: Result<_, String> = read_chunks(&files, "h", "b", |_, _| Ok(Some(long.clone())));
    assert_eq!(read, Ok(Err("big.rs:1-1".to_owned())));
    let fits = "é".repeat(MAX_CODE);
    let read: Result<_, String> = read_chunks(&files, "h", "b", |_, _| Ok(Some(fits.clone())));
    assert_eq!(
        read.unwrap().unwrap()[0].text,
        fits,
        "the limit counts characters"
    );
}

#[test]
fn the_request_asks_the_model_about_the_code_alone() {
    assert_eq!(
        request("makes network calls", "fn a() {}"),
        serde_json::json!({
            "model": MODEL,
            "state": {"path": "", "code": "fn a() {}"},
            "questions": {"q0": {"type": "noul", "instructions": "The `code` makes network calls"}},
        })
    );
}
