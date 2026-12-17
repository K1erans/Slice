use super::*;
use crate::guide::{
    CommentKind, DeepRead, DiffRef, Guide, JevVerdict, PostMark, QuizKind, QuizQuestion, RealGuide,
    ReviewTarget, Whiteboard, WrittenPrompt,
};

/// A new file's patch, every line added (reference `newFilePatch`).
fn new_file(path: &str, lines: &[&str]) -> String {
    let body: String = lines.iter().map(|l| format!("+{l}\n")).collect();
    format!(
        "diff --git a/{path} b/{path}\nnew file mode 100644\n--- /dev/null\n+++ b/{path}\n@@ -0,0 +1,{} @@\n{body}",
        lines.len()
    )
}

fn at(path: &str, patch: &str) -> BTreeMap<String, String> {
    [(path.to_owned(), patch.to_owned())].into()
}

fn v1() -> String {
    new_file(
        "a.ts",
        &[
            "import { db } from './db';",
            "",
            "export function login(u: string) {",
            "  return db.query(`SELECT ${u}`);",
            "}",
            "",
            "export function logout() {",
            "  session.clear();",
            "}",
        ],
    )
}

/// Two lines added at the top; the query rewritten; logout untouched (so it moves down by two).
fn v2() -> String {
    new_file(
        "a.ts",
        &[
            "import { db } from './db';",
            "import { hash } from './hash';",
            "// sessions",
            "",
            "export function login(u: string) {",
            "  return db.query('SELECT ?', [u]);",
            "}",
            "",
            "export function logout() {",
            "  session.clear();",
            "}",
        ],
    )
}

fn texts(lines: &[&str]) -> Vec<String> {
    lines.iter().map(|l| l.to_string()).collect()
}

/// Relocates lines start..=end of `a.ts` as anchored in `from`, against `to`.
fn moved(from: &str, start: u32, end: u32, to: &str) -> (CarryStatus, u32, u32) {
    let a = anchor(from, Side::Additions, start, end);
    relocate("a.ts", Side::Additions, start, end, &a, &at("a.ts", to))
}

// ---------------------------------------------------------------------------
// Anchors and relocation (reference test/review-memory.test.ts)

#[test]
fn anchor_reads_the_commented_lines() {
    assert_eq!(
        anchor(&v1(), Side::Additions, 7, 8).lines,
        texts(&["export function logout() {", "  session.clear();"])
    );
}

#[test]
fn anchor_is_empty_when_the_patch_does_not_show_every_line() {
    assert!(anchor(&v1(), Side::Additions, 8, 40).lines.is_empty());
    assert!(
        anchor(&v1(), Side::Additions, 5, 4).lines.is_empty(),
        "a backwards range is nothing"
    );
    assert!(anchor("", Side::Additions, 1, 1).lines.is_empty());
}

#[test]
fn anchor_reads_removed_lines_on_the_old_side() {
    let patch = "diff --git a/a b/a\n--- a/a\n+++ b/a\n@@ -1,2 +1,2 @@\n-old\n+new\n same\n";
    assert_eq!(anchor(patch, Side::Deletions, 1, 1).lines, texts(&["old"]));
    assert_eq!(
        side_lines(patch, Side::Additions),
        vec![(1, "new".into()), (2, "same".into())]
    );
}

#[test]
fn side_lines_skip_junk_and_survive_huge_numbers() {
    assert!(side_lines("+no hunk yet\n@@ -x +y @@\n+still none", Side::Additions).is_empty());
    let huge = format!("@@ -1 +{} @@\n+a\n+b\n c", u32::MAX);
    let lines = side_lines(&huge, Side::Additions);
    assert_eq!(lines.len(), 3, "numbers saturate rather than overflow");
    assert_eq!(
        side_lines(
            "@@ -1,0 +1 @@\n+a\n\\ No newline at end of file",
            Side::Additions
        ),
        vec![(1, "a".into())]
    );
}

#[test]
fn same_code_in_the_same_place() {
    assert_eq!(moved(&v1(), 8, 8, &v1()), (CarryStatus::Same, 8, 8));
}

#[test]
fn same_code_moved_follows_it() {
    assert_eq!(moved(&v1(), 8, 8, &v2()), (CarryStatus::Moved, 10, 10));
    assert_eq!(
        moved(&v1(), 7, 8, &v2()),
        (CarryStatus::Moved, 9, 10),
        "a range keeps its length"
    );
}

#[test]
fn rewritten_code_is_changed_and_left_where_it_was() {
    assert_eq!(moved(&v1(), 4, 4, &v2()), (CarryStatus::Changed, 4, 4));
}

#[test]
fn a_file_that_left_the_diff_is_gone() {
    let a = anchor(&v1(), Side::Additions, 8, 8);
    assert_eq!(
        relocate("a.ts", Side::Additions, 8, 8, &a, &BTreeMap::new()),
        (CarryStatus::Gone, 8, 8)
    );
}

#[test]
fn whitespace_only_changes_still_match() {
    let reindented = new_file(
        "a.ts",
        &[
            "x",
            "y",
            "z",
            "w",
            "v",
            "u",
            "export function logout() {",
            "    session.clear();",
        ],
    );
    assert_eq!(moved(&v1(), 8, 8, &reindented).0, CarryStatus::Same);
    let padded = Anchor {
        lines: texts(&["   session.clear();\t"]),
        ..Default::default()
    };
    assert_eq!(
        relocate("a.ts", Side::Additions, 8, 8, &padded, &at("a.ts", &v1())).0,
        CarryStatus::Same
    );
}

#[test]
fn no_anchor_stays_put_while_its_file_is_in_the_diff() {
    let none = Anchor::default();
    assert_eq!(
        relocate("a.ts", Side::Additions, 3, 3, &none, &at("a.ts", &v2())),
        (CarryStatus::Same, 3, 3)
    );
}

#[test]
fn multi_line_anchors_must_stay_consecutive() {
    let split = new_file(
        "a.ts",
        &[
            "export function logout() {",
            "  audit();",
            "  session.clear();",
        ],
    );
    assert_eq!(moved(&v1(), 7, 8, &split).0, CarryStatus::Changed);
}

fn braces() -> String {
    new_file(
        "b.ts",
        &[
            "function a() {",
            "  doA();",
            "}",
            "",
            "function b() {",
            "  doB();",
            "}",
        ],
    )
}

fn brace(to: &str) -> (CarryStatus, u32, u32) {
    let a = anchor(&braces(), Side::Additions, 3, 3);
    relocate("b.ts", Side::Additions, 3, 3, &a, &at("b.ts", to))
}

#[test]
fn a_trivial_anchor_keeps_the_lines_around_it() {
    let a = anchor(&braces(), Side::Additions, 3, 3);
    assert_eq!(
        (a.before.as_deref(), a.after.as_deref()),
        (Some("  doA();"), Some(""))
    );
}

#[test]
fn a_brace_whose_function_was_removed_is_not_found_at_the_end_of_another() {
    assert_eq!(
        brace(&new_file("b.ts", &["function b() {", "  doB();", "}"])).0,
        CarryStatus::Changed
    );
}

#[test]
fn a_brace_with_lines_added_above_follows_the_right_one() {
    let after = new_file(
        "b.ts",
        &[
            "// header",
            "function a() {",
            "  doA();",
            "}",
            "",
            "function b() {",
            "  doB();",
            "}",
        ],
    );
    assert_eq!(brace(&after), (CarryStatus::Moved, 4, 4));
}

#[test]
fn a_trivial_anchor_without_context_matches_the_nearest_copy() {
    let bare = Anchor {
        lines: texts(&["}"]),
        ..Default::default()
    };
    let after = new_file(
        "b.ts",
        &["function b() {", "  doB();", "}", "x", "y", "z", "}"],
    );
    assert_eq!(
        relocate("b.ts", Side::Additions, 6, 6, &bare, &at("b.ts", &after)),
        (CarryStatus::Moved, 7, 7)
    );
}

#[test]
fn a_plain_line_prefers_the_copy_with_the_same_neighbours_even_over_its_old_place() {
    let p1 = new_file(
        "c.ts",
        &[
            "if (x) {",
            "  return null;",
            "}",
            "if (y) {",
            "  return null;",
            "}",
        ],
    );
    // The second `return null;` (line 5). Three lines added on top: the FIRST copy now sits on line 5.
    let a = anchor(&p1, Side::Additions, 5, 5);
    let p2 = new_file(
        "c.ts",
        &[
            "// 1",
            "// 2",
            "// 3",
            "if (x) {",
            "  return null;",
            "}",
            "if (y) {",
            "  return null;",
            "}",
        ],
    );
    assert_eq!(
        relocate("c.ts", Side::Additions, 5, 5, &a, &at("c.ts", &p2)),
        (CarryStatus::Moved, 8, 8)
    );
}

#[test]
fn of_identical_copies_the_nearest_wins() {
    let line = "let total = compute_total(items);";
    let a = Anchor {
        lines: texts(&[line]),
        ..Default::default()
    };
    let p = new_file("d.rs", &["a", line, "b", "c", "d", "e", line]);
    assert_eq!(
        relocate("d.rs", Side::Additions, 6, 6, &a, &at("d.rs", &p)),
        (CarryStatus::Moved, 7, 7)
    );
    assert_eq!(
        relocate("d.rs", Side::Additions, 3, 3, &a, &at("d.rs", &p)),
        (CarryStatus::Moved, 2, 2)
    );
}

#[test]
fn fingerprint_changes_with_the_patch_or_the_blob() {
    let a = FileDiff::new("a.rs", "+a");
    assert_eq!(
        fingerprint(&a),
        fingerprint(&FileDiff::new("other.rs", "+a")),
        "the path is not content"
    );
    assert_ne!(fingerprint(&a), fingerprint(&FileDiff::new("a.rs", "+b")));
    let blob = FileDiff {
        blob: Some("sha".into()),
        ..a.clone()
    };
    assert_ne!(fingerprint(&a), fingerprint(&blob));
}

// ---------------------------------------------------------------------------
// Capture and restore

fn rev(hash: &str) -> Revision {
    Revision::LocalChanges { hash: hash.into() }
}

fn question(text: &str) -> QuizQuestion {
    QuizQuestion {
        kind: QuizKind::Why,
        question: text.into(),
        options: vec!["yes".into(), "no".into(), "maybe".into()],
        answer: 0,
        explanation: String::new(),
        refs: Vec::new(),
    }
}

fn chapter(title: &str, files: &[&str], checks: &[&str], prompts: &[&str]) -> Section {
    Section {
        title: title.into(),
        overview: String::new(),
        door: None,
        sketch: None,
        diffs: files
            .iter()
            .map(|f| DiffRef {
                file: (*f).into(),
                summary: String::new(),
            })
            .collect(),
        deep_read: Some(DeepRead {
            pseudocode: String::new(),
            call_stack: Vec::new(),
            checks: checks.iter().map(|q| question(q)).collect(),
            evidence: None,
            prompts: prompts
                .iter()
                .map(|q| WrittenPrompt {
                    question: (*q).into(),
                    answer: String::new(),
                    refs: Vec::new(),
                })
                .collect(),
        }),
        role: None,
    }
}

fn guide(sections: Vec<Section>, quiz: &[&str]) -> Guide {
    Guide {
        title: "Change".into(),
        intent: String::new(),
        overview: None,
        sections,
        unplaced: Vec::new(),
        tests: Vec::new(),
        tests_overview: String::new(),
        whiteboard: Some(Whiteboard {
            summary: String::new(),
            deviations: Vec::new(),
            decisions: Vec::new(),
            weakest_point: String::new(),
            hardest_question: (String::new(), String::new()),
            failures: Vec::new(),
            not_verified: Vec::new(),
            quiz: quiz.iter().map(|q| question(q)).collect(),
        }),
        plan: None,
    }
}

fn review(files: Vec<FileDiff>, g: Guide, revision: Revision) -> Review {
    let mut r = Review::new(ReviewTarget::LocalChanges, files);
    r.reviewed = vec![false; g.sections.len()];
    r.quiz_answers = vec![None; g.whiteboard.as_ref().map_or(0, |w| w.quiz.len())];
    r.guide = Some(g);
    r.real = Some(RealGuide {
        harness: slice_core::harness::Harness::Claude,
        model: None,
        place: "This computer".into(),
        revision,
        skipped: Vec::new(),
        declared: None,
    });
    r
}

fn file(path: &str, lines: &[&str]) -> FileDiff {
    let patch = new_file(path, lines);
    // Hunks only, the way `FileDiff::unified` holds them.
    FileDiff::new(path, &patch[patch.find("@@").unwrap()..])
}

fn a_v1() -> FileDiff {
    file(
        "a.rs",
        &["fn refund() {", "    charge.reverse(amount);", "}"],
    )
}
fn b_v1() -> FileDiff {
    file(
        "b.rs",
        &["fn log_refund() {", "    audit.write(\"refund\");", "}"],
    )
}

fn two_chapters() -> Guide {
    guide(
        vec![
            chapter(
                "Refunds reverse the charge",
                &["a.rs"],
                &["Why reverse?"],
                &["What breaks?"],
            ),
            chapter(
                "Refunds are audited",
                &["b.rs"],
                &["Where is it written?"],
                &[],
            ),
        ],
        &["Is it safe?"],
    )
}

fn line(id: u64, path: &str, start: u32, end: u32, text: &str) -> LineComment {
    LineComment {
        id,
        file: path.into(),
        side: Side::Additions,
        start,
        end,
        text: text.into(),
        severity: Severity::ShouldFix,
        from_last_round: false,
    }
}

/// A review of `two_chapters` where the reader did a bit of everything.
fn worked() -> Review {
    let mut r = review(vec![a_v1(), b_v1()], two_chapters(), rev("1"));
    r.reviewed = vec![true, true];
    r.quiz_answers = vec![Some(2)];
    r.check_answers.insert(0, vec![Some(1)]);
    r.check_answers.insert(1, vec![Some(0)]);
    r.attempts.insert(
        0,
        vec![vec![Attempt {
            text: "the refund".into(),
            verdict: Some(JevVerdict::Partly),
        }]],
    );
    r.code_shown.insert(1);
    r.line_comments
        .push(line(1, "a.rs", 2, 2, "Check the amount"));
    r.section_comments.push(SectionComment {
        id: 2,
        section: 1,
        text: "Audit format?".into(),
        severity: Severity::Nit,
    });
    r.global_comments.push(GlobalComment {
        id: 3,
        text: "Nice".into(),
        severity: Severity::Nit,
    });
    r
}

fn captured(r: &Review) -> Memory {
    let mut m = Memory::default();
    m.capture(r, Some(1), 2, &[true, true]);
    m
}

#[test]
fn an_unchanged_revision_restores_everything() {
    let mut r = worked();
    r.record_post(1.0, ReviewAction::Comment, true);
    let m = captured(&r);
    let mut back = review(vec![a_v1(), b_v1()], two_chapters(), rev("1"));
    let restored = back.clone();
    let got = m.restore(&mut back, &rev("1"));
    assert_eq!(
        got,
        Restored {
            changed: vec![],
            stop: Some(1),
            act: 2,
            visited: vec![true, true]
        }
    );
    assert_eq!(back.reviewed, r.reviewed);
    assert_eq!(back.quiz_answers, r.quiz_answers);
    assert_eq!(back.check_answers, r.check_answers);
    assert_eq!(back.attempts, r.attempts);
    assert_eq!(back.code_shown, r.code_shown);
    assert_eq!(back.line_comments, r.line_comments);
    assert_eq!(back.section_comments, r.section_comments);
    assert_eq!(back.global_comments, r.global_comments);
    assert_eq!(back.posted, r.posted);
    assert!(back.carry_over.is_empty() && back.changed.is_empty());
    assert_eq!(
        back.post_mark(1, "Check the amount", Severity::ShouldFix),
        PostMark::Posted
    );
    assert_eq!(
        back.files.len(),
        restored.files.len(),
        "the patch is left alone"
    );
}

#[test]
fn a_memory_survives_json_with_nothing_lost() {
    let mut r = worked();
    r.record_post(1.0, ReviewAction::RequestChanges, true);
    let mut m = captured(&r);
    m.guide = Some((rev("1"), "key".into()));
    m.last_round = Some(Round {
        revision: rev("1"),
        at: 5,
        action: Some(ReviewAction::RequestChanges),
        comments: m.comments.clone(),
    });
    m.decisions.insert(1, CarryDecision::Kept);
    let json = serde_json::to_string(&m).unwrap();
    assert_eq!(serde_json::from_str::<Memory>(&json).unwrap(), m);
    assert!(!m.is_empty());
    assert!(Memory::default().is_empty());
    assert!(serde_json::from_str::<Memory>("{}").unwrap().is_empty());
    let future = r#"{"stop":3,"someday":{"x":1},"chapters":[{"title":"T","tint":"red"}]}"#;
    let loaded: Memory = serde_json::from_str(future).unwrap();
    assert_eq!(
        (loaded.stop, loaded.chapters[0].title.as_str()),
        (Some(3), "T")
    );
}

#[test]
fn a_new_revision_flags_the_changed_chapter_and_keeps_what_still_holds() {
    let m = captured(&worked());
    let a_v2 = file(
        "a.rs",
        &["fn refund() {", "    charge.reverse(amount)?;", "}"],
    );
    // Regenerated: chapter one asks its old check again plus a new one.
    let g = guide(
        vec![
            chapter(
                "Refunds reverse the charge",
                &["a.rs"],
                &["  Why reverse?  ", "And now?"],
                &["What breaks?"],
            ),
            chapter(
                "Refunds are audited",
                &["b.rs"],
                &["Where is it written?"],
                &[],
            ),
        ],
        &["Is it safe?"],
    );
    let mut r = review(vec![a_v2, b_v1()], g, rev("2"));
    let got = m.restore(&mut r, &rev("2"));
    assert_eq!(got.changed, vec![0]);
    assert_eq!(r.changed, [0].into());
    assert_eq!(
        r.reviewed,
        vec![false, true],
        "the changed chapter's tick is cleared, the other's kept"
    );
    assert_eq!(
        r.check_answers[&0],
        vec![Some(1), None],
        "an unchanged question keeps its answer"
    );
    assert_eq!(r.check_answers[&1], vec![Some(0)]);
    assert_eq!(r.attempts[&0][0][0].text, "the refund");
    assert_eq!(r.quiz_answers, vec![Some(2)]);
    assert_eq!(
        (got.stop, got.act),
        (Some(1), 2),
        "the reader's place was an unchanged chapter"
    );
}

#[test]
fn a_chapter_never_opened_is_not_flagged_and_a_reader_on_a_changed_one_starts_it_over() {
    let mut r = worked();
    r.reviewed = vec![false, false];
    let mut m = Memory::default();
    m.capture(&r, Some(0), 3, &[true, false]);
    let mut next = review(
        vec![file("a.rs", &["changed"]), file("b.rs", &["changed"])],
        two_chapters(),
        rev("2"),
    );
    let got = m.restore(&mut next, &rev("2"));
    assert_eq!(
        got.changed,
        vec![0],
        "visited counts as read; never opened does not"
    );
    assert_eq!((got.stop, got.act), (Some(0), 0));
}

#[test]
fn a_file_added_to_a_chapter_changes_it() {
    let m = captured(&worked());
    let g = guide(
        vec![
            chapter("Refunds reverse the charge", &["a.rs", "c.rs"], &[], &[]),
            chapter("Refunds are audited", &["b.rs"], &[], &[]),
        ],
        &[],
    );
    let mut r = review(vec![a_v1(), b_v1(), file("c.rs", &["new"])], g, rev("2"));
    assert_eq!(m.restore(&mut r, &rev("2")).changed, vec![0]);
    assert_eq!(r.reviewed, vec![false, true]);
}

#[test]
fn a_regenerated_guide_matches_a_renamed_chapter_by_its_files() {
    let m = captured(&worked());
    let g = guide(
        vec![
            chapter("Audit trail", &["b.rs"], &["Where is it written?"], &[]),
            chapter("Charge reversal", &["a.rs"], &["Why reverse?"], &[]),
        ],
        &[],
    );
    let mut r = review(vec![a_v1(), b_v1()], g, rev("1"));
    let got = m.restore(&mut r, &rev("1"));
    assert!(got.changed.is_empty());
    assert_eq!(r.reviewed, vec![true, true]);
    assert_eq!(r.check_answers[&0], vec![Some(0)]);
    assert_eq!(r.check_answers[&1], vec![Some(1)]);
    assert_eq!(r.code_shown, [0].into(), "code shown follows its chapter");
    assert_eq!(got.stop, Some(0), "the reader's chapter moved to the top");
    assert_eq!(
        r.section_comments,
        vec![],
        "a chapter comment matches by title only"
    );
    assert_eq!(r.carry_over.len(), 1);
    assert_eq!(
        r.carry_over[0].place,
        CarryPlace::Chapter("Refunds are audited".into())
    );
    assert!(r.carry_over[0].never_sent);
}

#[test]
fn an_answer_out_of_range_is_dropped() {
    let mut m = captured(&worked());
    m.quiz.insert("Is it safe?".into(), 9);
    let mut r = review(vec![a_v1(), b_v1()], two_chapters(), rev("1"));
    m.restore(&mut r, &rev("1"));
    assert_eq!(r.quiz_answers, vec![None]);
}

#[test]
fn unsent_comments_follow_moved_lines_and_changed_ones_become_never_sent() {
    let base = file(
        "a.rs",
        &[
            "fn a() {",
            "    first_thing(one);",
            "    second_thing(two);",
            "}",
        ],
    );
    let mut r = review(vec![base, b_v1()], two_chapters(), rev("1"));
    r.line_comments.push(line(1, "a.rs", 2, 2, "follows"));
    r.line_comments.push(line(2, "a.rs", 3, 3, "rewritten"));
    r.line_comments.push(line(3, "b.rs", 2, 2, "file goes"));
    let m = captured(&r);
    let next = file(
        "a.rs",
        &[
            "// new",
            "fn a() {",
            "    first_thing(one);",
            "    second_thing(2);",
            "}",
        ],
    );
    let mut r2 = review(vec![next], two_chapters(), rev("2"));
    m.restore(&mut r2, &rev("2"));
    assert_eq!(r2.line_comments.len(), 1);
    assert_eq!(
        (
            r2.line_comments[0].id,
            r2.line_comments[0].start,
            r2.line_comments[0].end
        ),
        (1, 3, 3)
    );
    let entries: Vec<_> = r2
        .carry_over
        .iter()
        .map(|e| (e.id, e.status, e.never_sent, e.decision, e.line))
        .collect();
    assert_eq!(
        entries,
        vec![
            (2, CarryStatus::Changed, true, CarryDecision::Pending, 3),
            (3, CarryStatus::Gone, true, CarryDecision::Pending, 2)
        ]
    );
    assert_eq!(r2.carry_over[0].anchor, "    second_thing(two);");

    // Saved again, a never-sent comment is still remembered, and still comes back.
    let mut m2 = m.clone();
    m2.capture(&r2, None, 0, &[]);
    let mut r3 = review(r2.files.clone(), two_chapters(), rev("2"));
    m2.restore(&mut r3, &rev("2"));
    assert_eq!(
        r3.carry_over.iter().map(|e| e.id).collect::<Vec<_>>(),
        vec![2, 3]
    );
}

#[test]
fn a_kept_never_sent_comment_comes_back_under_its_id() {
    let mut r = review(vec![a_v1()], two_chapters(), rev("1"));
    r.line_comments.push(line(4, "a.rs", 2, 2, "amount?"));
    let mut m = captured(&r);
    m.decisions.insert(4, CarryDecision::Kept);
    let mut r2 = review(
        vec![file(
            "a.rs",
            &["fn refund() {", "    charge.undo(amount);", "}"],
        )],
        two_chapters(),
        rev("2"),
    );
    m.restore(&mut r2, &rev("2"));
    assert_eq!(
        r2.line_comments.iter().map(|c| c.id).collect::<Vec<_>>(),
        vec![4]
    );
    assert_eq!(r2.carry_over[0].decision, CarryDecision::Kept);
}

/// A review posted at revision 1, its comments the last round.
fn posted_round() -> Memory {
    let mut r = worked();
    r.record_post(1.0, ReviewAction::RequestChanges, true);
    let mut m = captured(&r);
    m.last_round = Some(Round {
        revision: rev("1"),
        at: 100,
        action: Some(ReviewAction::RequestChanges),
        comments: m.comments.clone(),
    });
    m
}

#[test]
fn a_posted_comment_kept_from_the_last_round_keeps_its_id_and_reads_posted() {
    let mut m = posted_round();
    m.decisions.insert(1, CarryDecision::Kept);
    m.decisions.insert(3, CarryDecision::Resolved);
    let mut r = review(vec![a_v1(), b_v1()], two_chapters(), rev("2"));
    m.restore(&mut r, &rev("2"));
    assert_eq!(r.line_comments.len(), 1);
    let c = &r.line_comments[0];
    assert_eq!((c.id, c.start), (1, 2));
    assert_eq!(r.post_mark(c.id, &c.text, c.severity), PostMark::Posted);
    assert!(
        r.section_comments.is_empty(),
        "pending: in the carry-over, not the review"
    );
    assert!(r.global_comments.is_empty(), "resolved: gone");
    let entries: Vec<_> = r
        .carry_over
        .iter()
        .map(|e| (e.id, e.status, e.decision, e.never_sent))
        .collect();
    assert_eq!(
        entries,
        vec![
            (1, CarryStatus::Same, CarryDecision::Kept, false),
            (2, CarryStatus::Same, CarryDecision::Pending, false),
            (3, CarryStatus::Same, CarryDecision::Resolved, false),
        ]
    );
    assert_eq!(
        r.carry_over[1].place,
        CarryPlace::Chapter("Refunds are audited".into())
    );
    assert!(r.unsent().is_empty(), "nothing kept is sent twice");
}

#[test]
fn a_kept_comment_keeps_its_edits_and_a_new_one_is_not_carried() {
    let mut m = posted_round();
    m.decisions.insert(1, CarryDecision::Kept);
    // Back at revision 2 the reader edited the kept comment and wrote a new one.
    let mut r = review(vec![a_v1(), b_v1()], two_chapters(), rev("2"));
    m.restore(&mut r, &rev("2"));
    r.line_comments[0].text = "Check the amount, and the currency".into();
    r.global_comments.push(GlobalComment {
        id: 9,
        text: "Also".into(),
        severity: Severity::Nit,
    });
    m.capture(&r, None, 0, &[true, true]);
    assert_eq!(m.decisions.get(&1), Some(&CarryDecision::Kept));
    let mut again = review(vec![a_v1(), b_v1()], two_chapters(), rev("2"));
    m.restore(&mut again, &rev("2"));
    assert_eq!(
        again.line_comments[0].text,
        "Check the amount, and the currency"
    );
    assert_eq!(
        again.post_mark(1, &again.line_comments[0].text, Severity::ShouldFix),
        PostMark::Edited
    );
    assert_eq!(
        again
            .global_comments
            .iter()
            .map(|c| c.id)
            .collect::<Vec<_>>(),
        vec![9]
    );
    assert_eq!(again.carry_over.len(), 3);
}

#[test]
fn a_kept_comment_whose_file_left_becomes_a_general_one() {
    let mut m = posted_round();
    m.comments = SavedComments::default();
    m.decisions.insert(1, CarryDecision::Kept);
    let mut r = review(vec![b_v1()], two_chapters(), rev("2"));
    m.restore(&mut r, &rev("2"));
    assert_eq!(r.global_comments.len(), 1);
    let c = &r.global_comments[0];
    assert_eq!((c.id, c.text.as_str()), (1, "Check the amount"));
    assert_eq!(r.post_mark(c.id, &c.text, c.severity), PostMark::Posted);
    assert!(
        r.outgoing().is_empty(),
        "a kept posted comment is not sent again"
    );
    assert_eq!(r.carry_over[0].status, CarryStatus::Gone);
}

#[test]
fn a_kept_never_sent_comment_whose_file_left_names_its_place() {
    let mut r = worked();
    r.line_comments[0].file = "c.rs".into();
    let mut m = captured(&r);
    m.decisions.insert(1, CarryDecision::Kept);
    let mut r2 = review(vec![a_v1(), b_v1()], two_chapters(), rev("2"));
    m.restore(&mut r2, &rev("2"));
    let c = r2.global_comments.iter().find(|c| c.id == 1).unwrap();
    assert!(
        c.text.starts_with("Earlier, on `c.rs` line 2:"),
        "{}",
        c.text
    );
}

#[test]
fn a_kept_posted_chapter_comment_whose_chapter_left_is_not_resent() {
    let mut m = posted_round();
    m.decisions.insert(2, CarryDecision::Kept);
    let g = guide(vec![chapter("Something else", &["a.rs"], &[], &[])], &[]);
    let mut r = review(vec![a_v1(), b_v1()], g, rev("2"));
    m.restore(&mut r, &rev("2"));
    let c = r.global_comments.iter().find(|c| c.id == 2).unwrap();
    assert_eq!(c.text, "Audit format?");
    assert!(r.outgoing().is_empty(), "{:?}", r.outgoing());
}

#[test]
fn the_changed_flag_survives_a_restart_at_the_new_revision() {
    let m = captured(&worked());
    let a_v2 = file(
        "a.rs",
        &["fn refund() {", "    charge.reverse(amount)?;", "}"],
    );
    let mut r = review(vec![a_v2.clone(), b_v1()], two_chapters(), rev("2"));
    let got = m.restore(&mut r, &rev("2"));
    assert_eq!(got.changed, vec![0]);
    let mut m2 = m.clone();
    m2.capture(&r, got.stop, got.act, &got.visited);
    let mut again = review(vec![a_v2.clone(), b_v1()], two_chapters(), rev("2"));
    let got2 = m2.restore(&mut again, &rev("2"));
    assert_eq!(got2.changed, vec![0], "flag survives the restart");
    assert_eq!(again.changed, BTreeSet::from([0]));

    // Read again (the app drops it from r.changed): the flag is gone for good.
    again.changed.clear();
    let mut m3 = m2.clone();
    m3.capture(&again, None, 0, &got2.visited);
    let mut third = review(vec![a_v2.clone(), b_v1()], two_chapters(), rev("2"));
    assert!(m3.restore(&mut third, &rev("2")).changed.is_empty());

    // Ticked again: the flag is gone too.
    let mut ticked = review(vec![a_v2.clone(), b_v1()], two_chapters(), rev("2"));
    m2.restore(&mut ticked, &rev("2"));
    ticked.reviewed[0] = true;
    let mut m4 = m2.clone();
    m4.capture(&ticked, None, 0, &got2.visited);
    let mut fourth = review(vec![a_v2, b_v1()], two_chapters(), rev("2"));
    assert!(m4.restore(&mut fourth, &rev("2")).changed.is_empty());
    assert_eq!(fourth.reviewed, vec![true, true]);
}

#[test]
fn an_old_chapter_memory_without_a_changed_mark_loads() {
    let m: Memory = serde_json::from_str(
        r#"{"chapters":[{"title":"Refunds","files":["a.rs"],"reviewed":true}]}"#,
    )
    .unwrap();
    assert!(!m.chapters[0].changed);
}

#[test]
fn a_posted_chapter_comment_survives_a_guideless_restore_and_capture() {
    let mut r = worked();
    r.record_post(1.0, ReviewAction::Comment, true);
    let m = captured(&r);
    let mut bare = Review::new(ReviewTarget::LocalChanges, vec![a_v1(), b_v1()]);
    bare.real = r.real.clone();
    m.restore(&mut bare, &rev("1"));
    let mut m2 = m.clone();
    m2.capture(&bare, None, 0, &[]);
    let mut back = review(vec![a_v1(), b_v1()], two_chapters(), rev("1"));
    m2.restore(&mut back, &rev("1"));
    let ids: Vec<u64> = back
        .section_comments
        .iter()
        .map(|c| c.id)
        .chain(back.carry_over.iter().map(|e| e.id))
        .collect();
    assert!(ids.contains(&2), "posted chapter comment 2 lost: {ids:?}");
}

#[test]
fn a_posted_line_comment_whose_lines_changed_survives_capture() {
    let mut r = worked();
    r.record_post(1.0, ReviewAction::Comment, true);
    let m = captured(&r);
    let a_v2 = file("a.rs", &["fn refund() {", "    charge.undo(total);", "}"]);
    let mut r2 = review(vec![a_v2.clone(), b_v1()], two_chapters(), rev("2"));
    m.restore(&mut r2, &rev("2"));
    let mut m2 = m.clone();
    m2.capture(&r2, None, 0, &[true, true]);
    let mut r3 = review(vec![a_v2, b_v1()], two_chapters(), rev("2"));
    m2.restore(&mut r3, &rev("2"));
    let e = r3
        .carry_over
        .iter()
        .find(|e| e.id == 1)
        .expect("still carried");
    assert_eq!((e.status, e.never_sent), (CarryStatus::Changed, false));
}

#[test]
fn a_reader_on_the_tests_or_everything_else_card_comes_back_there() {
    let mut g = two_chapters();
    g.unplaced = vec!["c.rs".into()];
    let mut r = review(vec![a_v1(), b_v1()], g.clone(), rev("1"));
    r.reviewed = vec![true, false];
    let mut m = Memory::default();
    m.capture(&r, Some(2), 1, &[true, false]);
    let mut back = review(vec![a_v1(), b_v1()], g.clone(), rev("1"));
    let got = m.restore(&mut back, &rev("1"));
    assert_eq!((got.stop, got.act), (Some(2), 1), "Everything else card");

    // A regenerated guide with one more chapter: still the same card, past the chapters.
    let mut g3 = g.clone();
    g3.sections.push(chapter("Third", &["c.rs"], &[], &[]));
    let mut more = review(vec![a_v1(), b_v1()], g3, rev("1"));
    assert_eq!(m.restore(&mut more, &rev("1")).stop, Some(3));

    // That card is gone: back on the Briefing.
    let mut none = review(vec![a_v1(), b_v1()], two_chapters(), rev("1"));
    let got = m.restore(&mut none, &rev("1"));
    assert_eq!((got.stop, got.act), (None, 0));
}

#[test]
fn chapters_with_equal_titles_match_by_their_files_first() {
    let g = guide(
        vec![
            chapter("Same", &["a.rs"], &[], &[]),
            chapter("Same", &["b.rs"], &[], &[]),
        ],
        &[],
    );
    let mut r = review(vec![a_v1(), b_v1()], g, rev("1"));
    r.reviewed = vec![false, true];
    let mut m = Memory::default();
    m.capture(&r, None, 0, &[false, true]);
    let g2 = guide(
        vec![
            chapter("Same", &["b.rs"], &[], &[]),
            chapter("Same", &["a.rs"], &[], &[]),
        ],
        &[],
    );
    let mut r2 = review(vec![a_v1(), b_v1()], g2, rev("1"));
    let got = m.restore(&mut r2, &rev("1"));
    assert_eq!(r2.reviewed, vec![true, false]);
    assert!(got.changed.is_empty(), "{:?}", got.changed);
}

#[test]
fn the_round_sent_at_this_revision_is_no_carry_over() {
    let m = posted_round();
    let mut r = review(vec![a_v1(), b_v1()], two_chapters(), rev("1"));
    m.restore(&mut r, &rev("1"));
    assert!(r.carry_over.is_empty());
    assert_eq!(r.total_comments(), 3);
    assert!(
        r.outgoing().iter().all(|c| c.kind != CommentKind::Line),
        "posted comments stay posted"
    );
}

#[test]
fn restoring_without_a_guide_keeps_comments_and_nothing_else() {
    let m = captured(&worked());
    let mut r = Review::new(ReviewTarget::LocalChanges, vec![a_v1(), b_v1()]);
    let got = m.restore(&mut r, &rev("1"));
    assert_eq!(got, Restored::default());
    assert_eq!(r.line_comments.len(), 1);
    assert_eq!(r.global_comments.len(), 1);
    assert_eq!(
        r.carry_over.len(),
        1,
        "a chapter comment with no chapter to sit on is listed"
    );
}

#[test]
fn capture_without_a_guide_keeps_the_chapters() {
    let mut m = captured(&worked());
    let before = m.chapters.clone();
    let mut r = Review::new(ReviewTarget::LocalChanges, vec![a_v1()]);
    r.section_comments.push(SectionComment {
        id: 2,
        section: 1,
        text: "Audit format?".into(),
        severity: Severity::Nit,
    });
    m.capture(&r, None, 0, &[]);
    assert_eq!(m.chapters, before);
    assert_eq!(
        m.revision,
        Some(rev("1")),
        "no guide shown: the revision stays"
    );
    assert_eq!(
        m.comments.chapters[0].0, "Refunds are audited",
        "the chapter's title is kept"
    );
}
