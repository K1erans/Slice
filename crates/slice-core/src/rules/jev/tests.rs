use super::{Chunk, MAX_CHUNK_LINES, cache_key, check, chunks};
use crate::rules::condition::{Check, Id, JevStatement, Score};
use crate::rules::snapshot::{ChunkScore, JevResult, JevState, Snapshot};
use crate::rules::verdict::{Reason, Severity};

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
        at_least: Score(at_least),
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

#[test]
fn no_scored_chunks_holds() {
    let got = check(
        &[statement(NET, 0.9)],
        &snap(vec![result(NET, JevState::Scored(vec![]))]),
    );
    assert!(matches!(got, Check::Holds(_)));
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
    let snapshot = snap(vec![
        result(NET, low.clone()),
        result(NET, JevState::Scored(vec![])),
    ]);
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
    let ok = JevState::Scored(vec![]);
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
