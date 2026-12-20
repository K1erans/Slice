use super::{AppReport, read, write};
use crate::rules::{ChunkScore, JevResult, JevState};

fn report() -> AppReport {
    AppReport {
        head: "4f2a".into(),
        head_seen: Some(1_700_000_000),
        jev: vec![
            JevResult {
                statement: "keeps every auth check --> <b>".into(),
                state: JevState::Scored(vec![ChunkScore {
                    chunk: "src/a.rs:1-9".into(),
                    score: 0.92,
                }]),
            },
            JevResult {
                statement: "no secrets".into(),
                state: JevState::Unreadable("logo.png".into()),
            },
            JevResult {
                statement: "x".into(),
                state: JevState::Unavailable("Jev isn't set up".into()),
            },
            JevResult {
                statement: "y".into(),
                state: JevState::Pending,
            },
        ],
    }
}

#[test]
fn a_written_report_reads_back_inside_other_text() {
    let text = format!("Ready: merge it in Slice\n\n{}\n", write(&report()));
    assert_eq!(read(&text), Some(report()));
}

#[test]
fn a_statement_with_a_comment_end_cannot_close_the_block() {
    let block = write(&report());
    assert_eq!(block.matches("-->").count(), 1, "{block}");
    assert!(!block[..block.len() - 3].contains('>'), "{block}");
}

#[test]
fn text_without_a_block_or_with_a_broken_one_reads_nothing() {
    assert_eq!(read(""), None);
    assert_eq!(read("Ready: merge it in Slice"), None);
    assert_eq!(read("<!-- slice-merge-report v1 {not json} -->"), None);
    assert_eq!(read("<!-- slice-merge-report v1 {\"head\":\"a\""), None);
    assert_eq!(
        read("<!-- slice-merge-report v2 {\"head\":\"a\",\"head_seen\":null,\"jev\":[]} -->"),
        None
    );
}

#[test]
fn the_first_block_counts() {
    let mut other = report();
    other.head = "beef".into();
    let text = format!("{}\n{}", write(&report()), write(&other));
    assert_eq!(read(&text).map(|r| r.head), Some("4f2a".into()));
}
