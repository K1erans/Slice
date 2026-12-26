//! Ported from the reference app's validator tests (test/whiteboard.test.ts,
//! test/deep-read.test.ts) plus the repair and coverage rules of
//! guide-prompt.ts and agent.ts.

use serde_json::{Value, json};

use super::{parse, schema};
use crate::guide::{DoorKind, Guide, Provenance, QuizKind, SketchFormat, TestsMode};

fn files(paths: &[&str]) -> Vec<String> {
    paths.iter().map(|p| p.to_string()).collect()
}

fn guide(raw: Value, changed: &[&str]) -> Guide {
    parse(Some(&raw), "", &files(changed), &[], TestsMode::Last).expect("a valid guide")
}

fn error(raw: Value, changed: &[&str]) -> String {
    parse(Some(&raw), "", &files(changed), &[], TestsMode::Last).expect_err("an invalid guide")
}

fn section(title: &str, diffs: &[&str]) -> Value {
    let diffs: Vec<Value> = diffs
        .iter()
        .map(|f| json!({ "file": f, "summary": "s" }))
        .collect();
    json!({ "title": title, "overview": "o", "diffs": diffs })
}

fn one(sections: Vec<Value>) -> Value {
    json!({ "title": "T", "intent": "i", "sections": sections, "unplacedFiles": [] })
}

fn titles(g: &Guide) -> Vec<&str> {
    g.sections.iter().map(|s| s.title.as_str()).collect()
}

// ---------------------------------------------------------------------------
// Schema

/// Every object closed, every property required, no union types: what both
/// Claude's `--json-schema` and Codex's strict output schema demand.
fn assert_strict(node: &Value, at: &str) {
    let Some(map) = node.as_object() else { return };
    assert!(
        !map.contains_key("oneOf") && !map.contains_key("anyOf"),
        "{at}: union"
    );
    if let Some(props) = map.get("properties").and_then(Value::as_object) {
        assert_eq!(
            map.get("additionalProperties"),
            Some(&json!(false)),
            "{at}: open object"
        );
        let mut required: Vec<&str> = map["required"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        let mut keys: Vec<&str> = props.keys().map(String::as_str).collect();
        required.sort();
        keys.sort();
        assert_eq!(required, keys, "{at}: not every field required");
        for (key, child) in props {
            assert_strict(child, &format!("{at}.{key}"));
        }
    }
    if let Some(items) = map.get("items") {
        assert_strict(items, &format!("{at}[]"));
    }
}

#[test]
fn schema_is_strict_everywhere() {
    assert_strict(&schema(), "guide");
}

#[test]
fn schema_has_the_reference_extensions() {
    let s = schema();
    assert_eq!(
        s["required"],
        json!(["title", "intent", "sections", "unplacedFiles", "whiteboard"])
    );
    let section = &s["properties"]["sections"]["items"];
    assert_eq!(
        section["required"],
        json!(["title", "overview", "diffs", "door", "sketch", "deepRead"])
    );
    assert_eq!(
        section["properties"]["door"]["properties"]["kind"]["enum"],
        json!(["one-way", "two-way"])
    );
    assert_eq!(
        section["properties"]["deepRead"]["required"],
        json!(["pseudocode", "callStack", "checks", "evidence", "prompts"])
    );
    let quiz = &s["properties"]["whiteboard"]["properties"]["quiz"]["items"];
    assert_eq!(
        quiz["required"],
        json!([
            "kind",
            "question",
            "options",
            "answer",
            "explanation",
            "refs",
            "decision"
        ])
    );
    assert!(
        quiz["properties"]["kind"]["enum"]
            .as_array()
            .unwrap()
            .contains(&json!("tradeoff"))
    );
    assert!(
        s["properties"]["whiteboard"]["required"]
            .as_array()
            .unwrap()
            .contains(&json!("deviations"))
    );
}

// ---------------------------------------------------------------------------
// Where the answer comes from, and repair

const MALFORMED: &str = "Guide generation returned empty or malformed output.";

#[test]
fn structured_wins_when_it_has_a_section() {
    let text = one(vec![section("From text", &["a.ts"])]).to_string();
    let g = parse(
        Some(&one(vec![section("Structured", &["a.ts"])])),
        &text,
        &files(&["a.ts"]),
        &[],
        TestsMode::Last,
    )
    .unwrap();
    assert_eq!(titles(&g), ["Structured"]);
}

#[test]
fn structured_with_no_section_falls_back_to_the_text() {
    let text = one(vec![section("From text", &["a.ts"])]).to_string();
    for structured in [
        one(vec![]),
        json!([1, 2]),
        json!("nope"),
        json!({ "sections": "x" }),
    ] {
        let g = parse(Some(&structured), &text, &files(&["a.ts"]), &[], TestsMode::Last).unwrap();
        assert_eq!(titles(&g), ["From text"]);
    }
}

#[test]
fn repairs_fenced_prose_wrapped_trailing_comma_and_truncated_text() {
    let body = r#"{"title":"T","intent":"i","sections":[{"title":"S","overview":"a, }","diffs":[{"file":"a.ts","summary":"s"},]},],"unplacedFiles":[],}"#;
    let cases = [
        format!("```json\n{body}\n```"),
        format!("```JSON {body}```  "),
        format!("Here is the guide:\n{body}\nHope that helps."),
        format!("  \n\t{body}\n\n"),
        r#"{"title":"T","intent":"i","sections":[{"title":"S","overview":"a, }","diffs":[{"file":"a.ts","summary":"cut off"#.to_string(),
        "\r\n".to_string() + &body.replace('\n', "\r\n"),
    ];
    for text in cases {
        let g = parse(None, &text, &files(&["a.ts"]), &[], TestsMode::Last)
            .unwrap_or_else(|e| panic!("{e}: {text}"));
        assert_eq!(titles(&g), ["S"], "{text}");
        assert_eq!(
            g.sections[0].overview, "a, }",
            "commas inside strings are content"
        );
    }
}

#[test]
fn unrepairable_or_empty_text_is_malformed() {
    for text in [
        "",
        "   ",
        "no json here",
        "{\"sections\": []}",
        "[1,2]",
        "{{{{",
        "```\n```",
    ] {
        assert_eq!(
            parse(None, text, &files(&["a.ts"]), &[], TestsMode::Last).unwrap_err(),
            MALFORMED,
            "{text:?}"
        );
    }
    // Repaired to a section, but not a usable one.
    assert_eq!(
        parse(None, "{\"sections\":[1", &files(&["a.ts"]), &[], TestsMode::Last).unwrap_err(),
        "Guide generation returned no usable sections."
    );
}

#[test]
fn deeply_nested_garbage_is_an_error_not_a_crash() {
    let text = "{\"sections\":[".to_string() + &"[".repeat(100_000);
    assert!(parse(None, &text, &files(&["a.ts"]), &[], TestsMode::Last).is_err());
}

// ---------------------------------------------------------------------------
// Coverage

#[test]
fn refs_outside_the_change_are_dropped_and_a_section_that_lost_every_diff_goes() {
    let g = guide(
        one(vec![
            section("Real", &["a.ts", "ghost.ts"]),
            section("All ghosts", &["ghost.ts", "other.ts"]),
        ]),
        &["a.ts"],
    );
    assert_eq!(titles(&g), ["Real"]);
    assert_eq!(
        g.sections[0]
            .diffs
            .iter()
            .map(|d| d.file.as_str())
            .collect::<Vec<_>>(),
        ["a.ts"]
    );
}

#[test]
fn a_file_placed_twice_keeps_its_first_placement() {
    let g = guide(
        one(vec![
            section("First", &["a.ts", "a.ts"]),
            section("Second", &["a.ts", "b.ts"]),
        ]),
        &["a.ts", "b.ts"],
    );
    assert_eq!(g.sections[0].diffs.len(), 1);
    assert_eq!(
        g.sections[1]
            .diffs
            .iter()
            .map(|d| d.file.as_str())
            .collect::<Vec<_>>(),
        ["b.ts"]
    );
}

#[test]
fn a_prose_only_section_is_kept_only_with_an_overview() {
    let g = guide(
        one(vec![
            json!({ "title": "Context", "overview": "Why this exists.", "diffs": [] }),
            json!({ "title": "Blank", "overview": "   ", "diffs": [] }),
            json!({ "title": "", "overview": "", "diffs": [] }),
            section("Code", &["a.ts"]),
        ]),
        &["a.ts"],
    );
    assert_eq!(titles(&g), ["Context", "Code"]);
}

#[test]
fn a_section_with_diffs_but_no_title_is_named() {
    let g = guide(
        one(vec![
            json!({ "title": "  ", "overview": "", "diffs": [{ "file": "a.ts" }] }),
        ]),
        &["a.ts"],
    );
    assert_eq!(titles(&g), ["Untitled section"]);
    assert_eq!(g.sections[0].diffs[0].summary, "");
}

#[test]
fn malformed_sections_and_diffs_are_skipped() {
    let g = guide(
        json!({ "title": "T", "intent": "i", "sections": [
            1, null, "x", [],
            { "title": "S", "overview": 3, "diffs": [7, { "file": 2 }, { "summary": "no file" }, { "file": "a.ts", "summary": 5 }] },
        ] }),
        &["a.ts"],
    );
    assert_eq!(titles(&g), ["S"]);
    assert_eq!(g.sections[0].overview, "");
    assert_eq!(g.sections[0].diffs.len(), 1);
}

#[test]
fn whitespace_padded_paths_match_the_changed_file() {
    let g = guide(one(vec![section("S", &["  a.ts\n"])]), &["a.ts"]);
    assert_eq!(g.sections[0].diffs[0].file, "a.ts");
    assert!(g.unplaced.is_empty());
}

#[test]
fn every_section_outside_the_change_names_the_files() {
    let e = error(
        one(vec![
            section("S", &["x.ts", "y.ts"]),
            section("T", &["x.ts"]),
        ]),
        &["a.ts"],
    );
    assert_eq!(
        e,
        "The guide referenced 2 files outside the change under review (x.ts, y.ts). It may have guided a different commit."
    );
    let e = error(
        one(vec![section("S", &["x.ts", "y.ts", "z.ts", "w.ts"])]),
        &["a.ts"],
    );
    assert!(
        e.starts_with(
            "The guide referenced 4 files outside the change under review (x.ts, y.ts, z.ts, …)."
        ),
        "{e}"
    );
    let e = error(one(vec![section("S", &["x\u{202e}.ts"])]), &["a.ts"]);
    assert!(
        e.contains("(x.ts)"),
        "control characters stripped from the message: {e}"
    );
}

#[test]
fn no_usable_section_is_its_own_error() {
    // Structured with no section falls back to the (empty) text.
    assert_eq!(error(one(vec![]), &["a.ts"]), MALFORMED);
    for raw in [
        one(vec![
            json!({ "title": "Blank", "overview": " ", "diffs": [] }),
        ]),
        one(vec![json!({ "title": "", "overview": "", "diffs": [] })]),
    ] {
        assert_eq!(
            error(raw, &["a.ts"]),
            "Guide generation returned no usable sections."
        );
    }
}

#[test]
fn unplaced_is_the_models_real_files_plus_every_changed_file_never_placed() {
    let raw = json!({
        "title": "T", "intent": "i",
        "sections": [section("S", &["a.ts"])],
        "unplacedFiles": ["c.ts", "ghost.ts", "a.ts", 4, " c.ts"],
    });
    let g = guide(raw, &["a.ts", "b.ts", "c.ts"]);
    assert_eq!(g.unplaced, ["c.ts", "b.ts"]);
}

#[test]
fn title_and_intent_fall_back() {
    let g = guide(
        json!({ "title": "  ", "intent": 3, "sections": [section("S", &["a.ts"])] }),
        &["a.ts"],
    );
    assert_eq!(g.title, "Guided review");
    assert_eq!(g.intent, "");
    assert!(g.overview.is_none() && g.plan.is_none());
    assert!(g.tests.is_empty() && g.tests_overview.is_empty());
}

#[test]
fn control_and_bidi_characters_are_removed_from_prose() {
    let raw = one(vec![
        json!({ "title": "A\u{202e}B\u{7}", "overview": "line\n\tindented\u{2066}", "diffs": [{ "file": "a.ts", "summary": "s" }] }),
    ]);
    let g = guide(raw, &["a.ts"]);
    assert_eq!(g.sections[0].title, "AB");
    assert_eq!(g.sections[0].overview, "line\n\tindented");
}

#[test]
fn a_huge_guide_keeps_ten_chapters_and_lists_every_other_file() {
    let paths: Vec<String> = (0..3000).map(|i| format!("src/f{i}.rs")).collect();
    let refs: Vec<&str> = paths.iter().map(String::as_str).collect();
    let sections: Vec<Value> = refs
        .chunks(3)
        .enumerate()
        .map(|(i, c)| section(&format!("S{i}"), c))
        .collect();
    let mut changed = refs.clone();
    changed.push("left/out.rs");
    let g = guide(one(sections), &changed);
    assert_eq!(g.sections.len(), 10);
    assert_eq!(g.unplaced.len(), 2971);
    assert_eq!(g.unplaced[0], "src/f30.rs");
    assert_eq!(g.unplaced.last().unwrap(), "left/out.rs");
}

// ---------------------------------------------------------------------------
// Doors and sketches

fn door_of(kind: Value) -> Option<DoorKind> {
    let raw = one(vec![
        json!({ "title": "S", "overview": "o", "diffs": [{ "file": "a.ts" }], "door": { "kind": kind, "reason": "  r  ", "blastRadius": " Small ", "ramifications": "" } }),
    ]);
    guide(raw, &["a.ts"]).sections[0]
        .door
        .as_ref()
        .map(|d| d.kind)
}

#[test]
fn door_spellings_are_normalised_and_an_unknown_one_is_unclassified() {
    assert_eq!(door_of(json!("one-way")), Some(DoorKind::OneWay));
    assert_eq!(door_of(json!(" One-Way ")), Some(DoorKind::OneWay));
    assert_eq!(door_of(json!("one_way")), Some(DoorKind::OneWay));
    assert_eq!(door_of(json!("one-way door")), Some(DoorKind::OneWay));
    assert_eq!(door_of(json!("TWOWAY")), Some(DoorKind::TwoWay));
    assert_eq!(door_of(json!("two way")), Some(DoorKind::TwoWay));
    assert_eq!(door_of(json!("maybe")), None);
    assert_eq!(door_of(json!("")), None);
    assert_eq!(door_of(json!(1)), None);
}

#[test]
fn door_text_is_trimmed() {
    let raw = one(vec![
        json!({ "title": "S", "overview": "o", "diffs": [{ "file": "a.ts" }], "door": { "kind": "two-way", "reason": "  r  ", "blastRadius": " Small " } }),
    ]);
    let g = guide(raw, &["a.ts"]);
    let door = g.sections[0].door.as_ref().unwrap();
    assert_eq!(
        (
            door.reason.as_str(),
            door.blast_radius.as_str(),
            door.ramifications.as_str()
        ),
        ("r", "Small", "")
    );
}

fn sketch_of(sketch: Value) -> Option<(SketchFormat, String, String)> {
    let raw = one(vec![
        json!({ "title": "S", "overview": "o", "diffs": [{ "file": "a.ts" }], "sketch": sketch }),
    ]);
    guide(raw, &["a.ts"]).sections[0]
        .sketch
        .as_ref()
        .map(|s| (s.format, s.label.clone(), s.content.clone()))
}

#[test]
fn sketches_lose_their_fence_and_empty_ones_go() {
    assert_eq!(
        sketch_of(
            json!({ "format": "tree", "label": " Call tree ", "content": "\n```text\n  a\n    b\n```\n\n" })
        ),
        Some((SketchFormat::Tree, "Call tree".into(), "  a\n    b".into()))
    );
    assert_eq!(
        sketch_of(json!({ "format": "odd", "label": "", "content": "  a\r\n- b\r\n+ c" })),
        Some((SketchFormat::Diff, "".into(), "  a\n- b\n+ c".into()))
    );
    assert_eq!(
        sketch_of(json!({ "format": "weird", "content": "a\nb" }))
            .unwrap()
            .0,
        SketchFormat::Tree
    );
    assert_eq!(
        sketch_of(json!({ "format": "PSEUDOCODE", "content": "x" }))
            .unwrap()
            .0,
        SketchFormat::Pseudocode
    );
    assert_eq!(
        sketch_of(json!({ "format": "tree", "label": "", "content": "  \n " })),
        None
    );
    assert_eq!(sketch_of(json!({ "format": "tree", "label": "x" })), None);
    assert_eq!(sketch_of(json!("nope")), None);
}

// ---------------------------------------------------------------------------
// Whiteboard (test/whiteboard.test.ts)

fn raw_whiteboard() -> Value {
    json!({
        "summary": "Moves comments to the server.",
        "decisions": [
            { "area": "Storage", "choice": "JSON file per review", "provenance": "DEFAULT", "evidence": "not specified", "alternative": "localStorage", "matters": "lost drafts", "refs": [{ "file": "a.ts", "start": 3, "end": 5 }, { "file": "not-in-diff.ts", "start": 1, "end": 1 }] },
            { "area": "", "choice": "dropped: no area", "provenance": "stated", "evidence": "", "alternative": "", "matters": "", "refs": [] },
            { "area": "Ids", "choice": "x", "provenance": "vibes", "evidence": "", "alternative": "", "matters": "", "refs": [] },
        ],
        "weakestPoint": "Coarse ids.",
        "hardestQuestion": { "question": "Why not git notes?", "answer": "Because…" },
        "failures": [{ "trigger": "two runs", "outcome": "last write wins" }, { "trigger": "", "outcome": "dropped" }],
        "notVerified": ["concurrency", ""],
        "quiz": [
            { "kind": "why", "question": "Why the server?", "options": ["Random port", "Quota", "Sync"], "answer": 0, "explanation": "Per-origin storage.", "refs": [{ "file": "a.ts", "start": 9, "end": 2 }] },
            { "kind": "fails", "question": "Answer out of range", "options": ["a", "b"], "answer": 2, "explanation": "", "refs": [] },
            { "kind": "fails", "question": "Duplicate options", "options": ["a", "a"], "answer": 0, "explanation": "", "refs": [] },
            { "kind": "odd", "question": "Unknown kind becomes behaviour", "options": ["a", "b"], "answer": 1, "explanation": "", "refs": [] },
        ],
    })
}

fn with_whiteboard(whiteboard: Value, changed: &[&str]) -> Guide {
    let mut raw = one(vec![section("S", &["a.ts"])]);
    raw["whiteboard"] = whiteboard;
    guide(raw, changed)
}

#[test]
fn whiteboard_keeps_well_formed_decisions_and_drops_outside_refs() {
    let w = with_whiteboard(raw_whiteboard(), &["a.ts"])
        .whiteboard
        .unwrap();
    assert_eq!(w.decisions.len(), 1);
    assert_eq!(w.decisions[0].choice, "JSON file per review");
    assert_eq!(w.decisions[0].provenance, Provenance::Default);
    assert_eq!(
        w.decisions[0]
            .refs
            .iter()
            .map(|r| (r.file.as_str(), r.start, r.end))
            .collect::<Vec<_>>(),
        [("a.ts", 3, 5)]
    );
    assert_eq!(w.weakest_point, "Coarse ids.");
    assert_eq!(
        w.hardest_question,
        ("Why not git notes?".to_string(), "Because…".to_string())
    );
}

#[test]
fn whiteboard_drops_quiz_items_with_a_bad_answer_or_repeated_options() {
    let w = with_whiteboard(raw_whiteboard(), &["a.ts"])
        .whiteboard
        .unwrap();
    assert_eq!(
        w.quiz
            .iter()
            .map(|q| q.question.as_str())
            .collect::<Vec<_>>(),
        ["Why the server?", "Unknown kind becomes behaviour"]
    );
    assert_eq!(w.quiz[1].kind, QuizKind::Behaviour);
    assert_eq!(w.quiz[0].options, ["Random port", "Quota", "Sync"]);
    assert_eq!(
        (w.quiz[0].answer, w.quiz[0].explanation.as_str()),
        (0, "Per-origin storage.")
    );
}

#[test]
fn ref_ranges_collapse_when_backwards_and_are_capped() {
    let w = with_whiteboard(raw_whiteboard(), &["a.ts"])
        .whiteboard
        .unwrap();
    assert_eq!((w.quiz[0].refs[0].start, w.quiz[0].refs[0].end), (9, 9));
    let refs = json!([
        { "file": "a.ts", "start": 10, "end": 900 },
        { "file": "a.ts", "start": 0, "end": 3 },
        { "file": "a.ts", "start": 2.5, "end": 3 },
        { "file": "a.ts", "start": 4, "end": "x" },
        { "file": "a.ts", "start": 5, "end": 6 },
        { "file": "a.ts", "start": 7, "end": 8 },
    ]);
    let w = with_whiteboard(json!({ "summary": "s", "decisions": [{ "area": "A", "choice": "c", "provenance": "guess", "refs": refs }] }), &["a.ts"]).whiteboard.unwrap();
    let got: Vec<(u32, u32)> = w.decisions[0]
        .refs
        .iter()
        .map(|r| (r.start, r.end))
        .collect();
    // At most 4 refs are read; the bad ones among them are dropped.
    assert_eq!(got, [(10, 210), (4, 4)]);
}

#[test]
fn whiteboard_drops_empty_failures_and_notes() {
    let w = with_whiteboard(raw_whiteboard(), &["a.ts"])
        .whiteboard
        .unwrap();
    assert_eq!(
        w.failures,
        [("two runs".to_string(), "last write wins".to_string())]
    );
    assert_eq!(w.not_verified, ["concurrency"]);
}

#[test]
fn a_whiteboard_with_nothing_useful_is_none() {
    assert!(
        with_whiteboard(json!({ "decisions": [], "quiz": [] }), &["a.ts"])
            .whiteboard
            .is_none()
    );
    assert!(
        with_whiteboard(json!("nope"), &["a.ts"])
            .whiteboard
            .is_none()
    );
    assert!(
        with_whiteboard(json!({ "summary": "   " }), &["a.ts"])
            .whiteboard
            .is_none()
    );
}

#[test]
fn plan_deviations_keep_changed_refs_and_drop_empty_ones() {
    let w = with_whiteboard(
        json!({
            "summary": "s", "decisions": [], "weakestPoint": "", "hardestQuestion": { "question": "", "answer": "" }, "failures": [], "notVerified": [],
            "deviations": [
                { "planned": "store in SQLite", "built": "JSON files per review", "refs": [{ "file": "a.ts", "start": 1, "end": 2 }, { "file": "x.ts", "start": 1, "end": 1 }] },
                { "planned": "p", "built": "", "refs": [] },
            ],
            "quiz": [{ "kind": "tradeoff", "question": "Why sha256 of the identity rather than the identity itself?", "options": ["Paths can’t hold every identity safely", "It is faster"], "answer": 0, "explanation": "", "refs": [] }],
        }),
        &["a.ts"],
    )
    .whiteboard
    .unwrap();
    assert_eq!(w.deviations.len(), 1);
    assert_eq!(
        (
            w.deviations[0].planned.as_str(),
            w.deviations[0].built.as_str()
        ),
        ("store in SQLite", "JSON files per review")
    );
    assert_eq!(w.deviations[0].refs.len(), 1);
    assert_eq!(w.quiz[0].kind, QuizKind::Tradeoff);
}

fn kind_of(question: &str, kind: &str) -> QuizKind {
    let quiz = json!([{ "kind": kind, "question": question, "options": ["a", "b"], "answer": 0, "explanation": "", "refs": [] }]);
    with_whiteboard(json!({ "summary": "s", "quiz": quiz }), &["a.ts"])
        .whiteboard
        .unwrap()
        .quiz[0]
        .kind
}

#[test]
fn why_rather_than_questions_are_tradeoffs_whatever_the_label() {
    assert_eq!(
        kind_of(
            "Why does shuffledOrder use a seed rather than Math.random?",
            "why"
        ),
        QuizKind::Tradeoff
    );
    assert_eq!(
        kind_of(
            "Why drop a bad question instead of failing the guide?",
            "why"
        ),
        QuizKind::Tradeoff
    );
    assert_eq!(kind_of("  WHY not cache it?", "Why"), QuizKind::Tradeoff);
    assert_eq!(kind_of("Why is the answer locked?", "why"), QuizKind::Why);
    assert_eq!(kind_of("Why is nothing cached?", "why"), QuizKind::Why);
    assert_eq!(kind_of("Whynot rather than this?", "why"), QuizKind::Why);
    assert_eq!(
        kind_of(
            "What happens when the disk is full rather than empty?",
            "behaviour"
        ),
        QuizKind::Behaviour
    );
    assert_eq!(
        kind_of("Why it fails over and over?", "fails"),
        QuizKind::Fails
    );
}

#[test]
fn no_questions_on_decisions_the_reviewer_made() {
    let q = |question: &str, decision: i64| json!({ "kind": "why", "question": question, "options": ["a", "b"], "answer": 0, "explanation": "", "refs": [], "decision": decision });
    let raw = json!({
        "title": "T", "intent": "i", "unplacedFiles": [],
        "sections": [{
            "title": "S", "overview": "o", "door": { "kind": "one-way" }, "diffs": [{ "file": "a.ts", "summary": "s" }],
            "deepRead": {
                "pseudocode": "p", "callStack": [], "evidence": { "before": "", "after": "", "proof": "" },
                "checks": [q("check on stated", 0), q("check on default", 1)],
                "prompts": [{ "question": "prompt on stated", "answer": "x", "refs": [], "decision": 0 }, { "question": "prompt on nothing", "answer": "x", "refs": [], "decision": -1 }],
            },
        }],
        "whiteboard": {
            "summary": "s", "deviations": [], "weakestPoint": "", "hardestQuestion": { "question": "", "answer": "" }, "failures": [], "notVerified": [],
            "decisions": [
                { "area": "Guard", "choice": "Origin + JSON", "provenance": "stated", "evidence": "yes to all", "alternative": "", "matters": "", "refs": [] },
                { "area": "Ranking", "choice": "neighbours first", "provenance": "default", "evidence": "", "alternative": "", "matters": "", "refs": [] },
            ],
            "quiz": [q("Why the guard?", 0), q("Why rank by neighbours rather than distance?", 1), q("Unlinked question", -1)],
        },
    });
    let g = guide(raw, &["a.ts"]);
    let quiz: Vec<&str> = g
        .whiteboard
        .as_ref()
        .unwrap()
        .quiz
        .iter()
        .map(|q| q.question.as_str())
        .collect();
    assert_eq!(
        quiz,
        [
            "Why rank by neighbours rather than distance?",
            "Unlinked question"
        ]
    );
    let d = g.sections[0].deep_read.as_ref().unwrap();
    assert_eq!(
        d.checks
            .iter()
            .map(|q| q.question.as_str())
            .collect::<Vec<_>>(),
        ["check on default"]
    );
    assert_eq!(
        d.prompts
            .iter()
            .map(|q| q.question.as_str())
            .collect::<Vec<_>>(),
        ["prompt on nothing"]
    );
}

/// A chapter's questions after the quiz asked `asked` (on decision 1).
fn chapter_questions(asked: &str, checks: &[&str]) -> Vec<String> {
    let q = |question: &str| json!({ "kind": "behaviour", "question": question, "options": ["a", "b"], "answer": 0, "explanation": "", "refs": [], "decision": 1 });
    let raw = json!({
        "title": "T", "intent": "i",
        "sections": [{ "title": "S", "overview": "o", "diffs": [{ "file": "a.ts" }], "deepRead": { "pseudocode": "p", "checks": checks.iter().map(|c| q(c)).collect::<Vec<_>>() } }],
        "whiteboard": { "summary": "s", "quiz": [q(asked)] },
    });
    guide(raw, &["a.ts"]).sections[0]
        .deep_read
        .as_ref()
        .unwrap()
        .checks
        .iter()
        .map(|q| q.question.clone())
        .collect()
}

#[test]
fn no_question_twice() {
    let kept = chapter_questions(
        "Why does `relocate` score all matching runs rather than accept the old position when it matches?",
        &["Why does `relocate` score every matching run instead of checking the old place first?"],
    );
    assert!(kept.is_empty(), "the live run's near-duplicate is caught");
    let kept = chapter_questions(
        "Why does relocate require a neighbour match for trivial anchors?",
        &["Why is a corrupt memory file renamed aside rather than treated as empty?"],
    );
    assert_eq!(kept.len(), 1);
    let kept = chapter_questions(
        "What happens when the memory file for a review is corrupt JSON?",
        &["Why is a corrupt memory file renamed aside rather than treated as empty?"],
    );
    assert_eq!(kept.len(), 1, "same topic, different question");
    let kept = chapter_questions(
        "Unrelated?",
        &["How are the tokens stored?", "How are tokens stored?", "?"],
    );
    assert_eq!(
        kept,
        ["How are the tokens stored?", "?"],
        "repeats within the list go; a wordless one stays"
    );
}

// ---------------------------------------------------------------------------
// Deep read (test/deep-read.test.ts)

fn raw_deep_read() -> Value {
    json!({
        "pseudocode": "\n\nsaveRound(identity, comments)   # new\n  if not comments: return\n  write(file)\n\n",
        "callStack": [
            { "fn": "POST /api/feedback", "file": "src/server/cli.ts", "line": 640, "note": "parses the body" },
            { "fn": "saveRound", "file": "src/server/memory.ts", "line": 0, "note": "writes the last round" },
            { "fn": "", "file": "x.ts", "line": 1, "note": "dropped: no name" },
        ],
        "checks": [
            { "kind": "fails", "question": "What if saving throws?", "options": ["The send fails", "It is logged, the send goes on"], "answer": 1, "explanation": "try/catch", "refs": [{ "file": "src/server/cli.ts", "start": 190, "end": 198 }, { "file": "outside.ts", "start": 1, "end": 1 }] },
            { "kind": "why", "question": "bad answer", "options": ["a", "b"], "answer": 5, "explanation": "", "refs": [] },
        ],
    })
}

fn with_deep_read(deep_read: Value) -> Option<crate::guide::DeepRead> {
    let raw = one(vec![
        json!({ "title": "S", "overview": "o", "door": { "kind": "one-way", "reason": "r" }, "diffs": [{ "file": "src/server/cli.ts", "summary": "s" }], "deepRead": deep_read }),
    ]);
    guide(raw, &["src/server/cli.ts"])
        .sections
        .remove(0)
        .deep_read
}

#[test]
fn deep_read_keeps_named_frames_even_outside_the_change() {
    let d = with_deep_read(raw_deep_read()).unwrap();
    let frames: Vec<(&str, u32)> = d
        .call_stack
        .iter()
        .map(|f| (f.func.as_str(), f.line))
        .collect();
    assert_eq!(frames, [("POST /api/feedback", 640), ("saveRound", 0)]);
    assert_eq!(d.call_stack[1].file, "src/server/memory.ts");
}

#[test]
fn deep_read_drops_bad_checks_and_outside_refs() {
    let d = with_deep_read(raw_deep_read()).unwrap();
    assert_eq!(d.checks.len(), 1);
    assert_eq!(
        d.checks[0]
            .refs
            .iter()
            .map(|r| r.file.as_str())
            .collect::<Vec<_>>(),
        ["src/server/cli.ts"]
    );
}

#[test]
fn pseudocode_is_trimmed_of_blank_edges_and_capped_at_30_lines() {
    assert_eq!(
        with_deep_read(raw_deep_read()).unwrap().pseudocode,
        "saveRound(identity, comments)   # new\n  if not comments: return\n  write(file)"
    );
    let long: Vec<String> = (0..50).map(|i| format!("step {i}")).collect();
    let d =
        with_deep_read(json!({ "pseudocode": long.join("\r\n"), "callStack": [], "checks": [] }))
            .unwrap();
    assert_eq!(d.pseudocode.split('\n').count(), 30);
}

#[test]
fn a_deep_read_with_only_pseudocode_and_a_check_survives() {
    let d = with_deep_read(
        json!({ "pseudocode": "a()", "callStack": [], "checks": [raw_deep_read()["checks"][0]] }),
    )
    .unwrap();
    assert_eq!(
        (d.call_stack.len(), d.checks.len(), d.pseudocode.as_str()),
        (0, 1, "a()")
    );
}

#[test]
fn an_empty_deep_read_is_none() {
    assert!(with_deep_read(json!({ "pseudocode": "  ", "callStack": [], "checks": [] })).is_none());
    assert!(with_deep_read(Value::Null).is_none());
    assert!(with_deep_read(json!([1])).is_none());
}

fn one_way() -> Value {
    json!({
        "pseudocode": "saveRound()", "callStack": [], "checks": [],
        "evidence": { "before": "disk full: the send failed", "after": "the send goes through, error logged", "proof": "" },
        "prompts": [
            { "question": "What happens if the disk is full?", "answer": "The send goes through.", "refs": [{ "file": "src/server/cli.ts", "start": 1, "end": 2 }, { "file": "outside.ts", "start": 1, "end": 1 }] },
            { "question": "", "answer": "dropped: no question", "refs": [] },
        ],
    })
}

#[test]
fn one_way_evidence_is_kept_and_promptless_questions_dropped() {
    let d = with_deep_read(one_way()).unwrap();
    assert_eq!(
        d.evidence.as_ref().unwrap().after,
        "the send goes through, error logged"
    );
    assert_eq!(d.prompts.len(), 1);
    assert_eq!(d.prompts[0].answer, "The send goes through.");
    assert_eq!(
        d.prompts[0]
            .refs
            .iter()
            .map(|r| r.file.as_str())
            .collect::<Vec<_>>(),
        ["src/server/cli.ts"]
    );
}

#[test]
fn empty_evidence_is_left_out() {
    let mut raw = one_way();
    raw["evidence"] = json!({ "before": " ", "after": "", "proof": "a test" });
    assert!(with_deep_read(raw).unwrap().evidence.is_none());
}

// ---------------------------------------------------------------------------
// Hostile sizes

#[test]
fn a_huge_line_number_drops_the_ref_without_overflow() {
    let mut board = raw_whiteboard();
    board["decisions"][0]["refs"] = json!([
        { "file": "a.ts", "start": i64::MAX - 1, "end": i64::MAX },
        { "file": "a.ts", "start": "9223372036854775807", "end": "9223372036854775807" },
        { "file": "a.ts", "start": 4_294_967_290_i64, "end": 4_294_967_295_i64 },
        { "file": "a.ts", "start": 7, "end": 9 },
    ]);
    let w = with_whiteboard(board, &["a.ts"]).whiteboard.unwrap();
    let refs: Vec<(u32, u32)> = w.decisions[0]
        .refs
        .iter()
        .map(|r| (r.start, r.end))
        .collect();
    assert_eq!(refs, [(4_294_967_290, 4_294_967_295), (7, 9)]);
}

#[test]
fn free_text_is_capped_on_a_char_boundary() {
    let long = "é".repeat(30_000);
    let raw = json!({ "title": long, "intent": long, "sections": [
        { "title": long, "overview": long, "diffs": [{ "file": "a.ts", "summary": long }] },
    ], "unplacedFiles": [] });
    let g = guide(raw, &["a.ts"]);
    for (name, text) in [
        ("title", &g.title),
        ("intent", &g.intent),
        ("chapter title", &g.sections[0].title),
        ("overview", &g.sections[0].overview),
        ("summary", &g.sections[0].diffs[0].summary),
    ] {
        assert_eq!(text.chars().count(), 20_000, "{name}");
        assert!(text.chars().all(|c| c == 'é'), "{name}");
    }
}

#[test]
fn model_text_loses_invisible_characters() {
    let raw = one(vec![json!({
        "title": "A\u{e0041}\u{200b}B\u{ad}C\u{202e}D",
        "overview": "line one\nline\ttwo\u{2066}",
        "diffs": [{ "file": "a.ts", "summary": "s" }],
    })]);
    let g = guide(raw, &["a.ts"]);
    assert_eq!(g.sections[0].title, "ABCD");
    assert_eq!(g.sections[0].overview, "line one\nline\ttwo");
}

#[test]
fn a_chapter_citing_a_skipped_file_is_not_outside_the_change() {
    let skipped = files(&["Cargo.lock"]);
    let raw = one(vec![section("S", &["a.ts", "Cargo.lock"])]);
    let g = parse(Some(&raw), "", &files(&["a.ts"]), &skipped, TestsMode::Last)
        .expect("a valid guide");
    let placed: Vec<&str> = g.sections[0]
        .diffs
        .iter()
        .map(|d| d.file.as_str())
        .collect();
    assert_eq!(
        placed,
        ["a.ts"],
        "the skipped file is dropped from the chapter"
    );
    assert!(g.unplaced.is_empty(), "and never listed as missed");

    // Every chapter cites only skipped files: no usable chapter, not "a different commit".
    let raw = one(vec![section("S", &["Cargo.lock"])]);
    let e = parse(Some(&raw), "", &files(&["a.ts"]), &skipped, TestsMode::Last)
        .expect_err("no chapters");
    assert!(!e.contains("outside the change"), "{e}");
}

#[test]
fn parse_applies_tests_placement_modes() {
    let raw = one(vec![
        section("Core", &["src/a.rs", "src/a.test.ts"]),
        json!({
            "title": "Tests",
            "overview": "Before: failed. After: passes.",
            "diffs": [{ "file": "tests/b.rs", "summary": "covers retry" }],
        }),
    ]);
    let changed = files(&["src/a.rs", "src/a.test.ts", "tests/b.rs", "src/fake_db.rs"]);

    let last = parse(Some(&raw), "", &changed, &[], TestsMode::Last).unwrap();
    assert_eq!(titles(&last), ["Core"]);
    assert_eq!(last.sections[0].diffs.len(), 1);
    assert_eq!(last.sections[0].diffs[0].file, "src/a.rs");
    assert!(last.unplaced.is_empty());
    assert_eq!(
        last.tests.iter().map(|d| d.file.as_str()).collect::<Vec<_>>(),
        ["src/a.test.ts", "tests/b.rs", "src/fake_db.rs"]
    );
    assert_eq!(last.tests_overview, "Before: failed. After: passes.");

    let hidden = parse(Some(&raw), "", &changed, &[], TestsMode::Hide).unwrap();
    assert_eq!(titles(&hidden), ["Core"]);
    assert_eq!(hidden.sections[0].diffs.len(), 1);
    assert!(hidden.unplaced.is_empty());
    assert!(hidden.tests.is_empty());
    assert!(hidden.tests_overview.is_empty());

    let inline = parse(Some(&raw), "", &changed, &[], TestsMode::Inline).unwrap();
    assert_eq!(titles(&inline), ["Core", "Tests"]);
    assert_eq!(inline.sections[0].diffs.len(), 2);
    assert_eq!(inline.unplaced, ["src/fake_db.rs"]);
    assert!(inline.tests.is_empty());
}
