use super::*;
use std::collections::BTreeMap;

fn split(body: &str) -> Vec<&str> {
    sentences(body).into_iter().map(|s| &body[s]).collect()
}

/// `body` without the sentences that contain one of `gone`.
fn without(body: &str, gone: &[&str]) -> Edited {
    let mut changes = BTreeMap::new();
    for words in gone {
        let n = split(body).iter().position(|s| s.contains(words));
        let change = Change {
            becomes: Becomes::Gone,
            ..Change::default()
        };
        changes.insert(
            n.unwrap_or_else(|| panic!("no sentence has {words}")),
            change,
        );
    }
    edit(body, &changes)
}

#[test]
fn a_paragraph_splits_into_its_sentences() {
    let body = "It runs `a. B` first, e.g. `x`. Then v1.2 stops![^1] Wrapped\nover lines (see that). [^2] npm uses it. \
                [[Page. One]] *ends*[^3].\n";
    assert_eq!(
        split(body),
        [
            "It runs `a. B` first, e.g. `x`.",
            "Then v1.2 stops![^1]",
            "Wrapped\nover lines (see that). [^2]",
            "npm uses it.",
            "[[Page. One]] *ends*[^3].",
        ]
    );
}

#[test]
fn items_rows_and_quotes_are_sentences_and_headings_and_code_are_not() {
    let body = "# T. One\n\n- **Tests.** Run them. Twice.\n  Then stop.\n2. `b`\n\n> Quoted one.\n> And two.\n\n\
                | A | B |\n| --- | --- |\n| x. Y | a \\| b |\n\n```sh\nRun. This.\n```\n---\n***\n";
    assert_eq!(
        split(body),
        [
            "**Tests.** Run them.",
            "Twice.",
            "Then stop.",
            "`b`",
            "Quoted one.",
            "And two.",
            "| x. Y | a \\| b |"
        ]
    );
}

#[test]
fn unsourced_counts_statements() {
    assert_eq!(unsourced(""), 0);
    let body = "## H\n\nNone. Here.\n\nOne. Two[^1].\n\n- a\n- b[^2]\n- `x[^3]`\n\n| h | i |\n|---|---|\n| c | d |\n\
                | e[^1] | f |\n\n```\ncode\n```\n";
    assert_eq!(unsourced(body), 4);
}

#[test]
fn splitting_never_loses_a_byte_and_no_input_panics() {
    let bits = [
        "a",
        "Ünï. ",
        "e.g. ",
        "[^1]",
        "[^",
        "]",
        ". ",
        ".",
        "\n",
        "\r\n",
        "```",
        "```sh\n",
        "- ",
        "  - ",
        "1. ",
        "| ",
        " |\n",
        "|---|\n",
        "\\|",
        "> ",
        "# ",
        "**",
        "**L.** ",
        "`",
        "日本。",
        "🦀 ",
        ":",
        "So, ",
        "\u{a0}",
        "A",
        "[[",
        "]]",
        "](",
        ")",
    ];
    let mut seed = 7u64;
    let mut next = |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n as u64) as usize
    };
    for _ in 0..20_000 {
        let body: String = (0..next(24)).map(|_| bits[next(bits.len())]).collect();
        let parts = parts(&body);
        let joined: String = parts.iter().map(|p| &body[p.span.clone()]).collect();
        assert_eq!(joined, body);
        let sentences = sentences(&body);
        assert!(
            sentences.windows(2).all(|w| w[0].end <= w[1].start),
            "{body:?}"
        );
        assert!(
            sentences
                .iter()
                .all(|s| s.start < s.end && s.end <= body.len())
        );
        assert_eq!(edit(&body, &BTreeMap::new()).body, body);
        unsourced(&body);

        let mut changes = BTreeMap::new();
        for n in 0..sentences.len() {
            leans_on(&body, n);
            let becomes = match next(3) {
                0 => Becomes::Gone,
                1 => Becomes::Text("Short.".into()),
                _ => Becomes::Same,
            };
            changes.insert(
                n,
                Change {
                    becomes,
                    cite: vec!["9".into(); next(2)],
                },
            );
        }
        let edited = edit(&body, &changes);
        let code = |body: &str| -> Vec<String> {
            let parts = super::parts(body).into_iter();
            let code = parts.filter(|p| p.kind == Kind::Code);
            code.map(|p| body[p.span].trim().to_owned()).collect()
        };
        // Every code block is where it was or listed, and no text became one.
        let mut left = code(&edited.body);
        left.extend(edited.blocks.iter().map(|(code, _)| code.clone()));
        let mut all = code(&body);
        left.sort();
        all.sort();
        assert_eq!(left, all, "{body:?} {:?}", edited.body);
    }
}

#[test]
fn a_removed_sentence_leaves_its_marker_to_the_one_that_relied_on_it() {
    assert_eq!(
        without("One. Two.[^1] Three.[^2]\n", &["Two"]).body,
        "One.[^1] Three.[^2]\n"
    );
    assert_eq!(without("One.[^1] Two.[^2]\n", &["Two"]).body, "One.[^1]\n");
    assert_eq!(without("One.[^1] Two.\n", &["One"]).body, "Two.\n");
}

#[test]
fn a_removed_lead_in_takes_what_it_introduced() {
    let gone = |body: &str, lead: &str| {
        let edited = without(body, &[lead]);
        (edited.body, edited.dropped, edited.blocks)
    };
    let table = "A. Never:[^3]\n\n| a | b |\n|---|---|\n| c | d |\n\nEnd.\n";
    let left = ("A.[^3]\n\nEnd.\n".into(), vec![(2, 1)], vec![]);
    assert_eq!(gone(table, "Never"), left);
    // Code between the items is part of the list, code after it isn't.
    let list = "Never:\n\n- a\n  ```\n  x\n  ```\n- b:\n```\ny\n```\n- c\n\n```\nz\n```\n";
    let blocks = vec![("```\n  x\n  ```".into(), 0), ("```\ny\n```".into(), 0)];
    let left = ("```\nz\n```\n".into(), vec![(1, 0), (2, 0), (3, 0)], blocks);
    assert_eq!(gone(list, "Never"), left);
    let item = "- Never:\n  - a\n    - b\n- c\n";
    let left = ("- c\n".into(), vec![(1, 0), (2, 0)], vec![]);
    assert_eq!(gone(item, "Never"), left);
}

#[test]
fn what_a_removal_leaves_empty_goes_too() {
    let body = "Intro.\n\n## Why\n\n### Deep\n\nThese do:\n\n- one\n- two\n\n## Next\n\nEnd.\n";
    let edited = without(body, &["one", "two"]);
    assert_eq!(edited.body, "Intro.\n\n## Next\n\nEnd.\n");
    assert_eq!(edited.dropped, [(1, 3)]);
    assert_eq!(without(body, &["one"]).body, body.replace("- one\n", ""));
    // One with a source of its own stays, as a sentence.
    let sourced = "Text. These do:[^1]\n\n| a |\n|---|\n| b |\n\nEnd.\n";
    assert_eq!(
        without(sourced, &["b"]).body,
        "Text. These do.[^1]\n\nEnd.\n"
    );
    // A heading that was empty before isn't ours to remove.
    assert_eq!(
        without("## A\n\n## B\n\nOne. Two.\n", &["One"]).body,
        "## A\n\n## B\n\nTwo.\n"
    );
    assert_eq!(without("## A\n\nOnly.\n", &["Only"]).body, "");
}

#[test]
fn a_word_that_pointed_at_the_removed_sentence_goes() {
    for (next, now) in [
        ("Also, it ends.", "It ends."),
        ("So a fix can go live.", "A fix can go live."),
        ("Therefore it ends.", "It ends."),
        ("However, `x` ends.", "`x` ends."),
        ("So far it ends.", "So far it ends."),
        (
            "However you start it, it ends.",
            "However you start it, it ends.",
        ),
        ("Otherwise, it ends.", "Otherwise, it ends."),
        ("Sort it.", "Sort it."),
    ] {
        assert_eq!(
            without(&format!("Gone here. {next}\n"), &["Gone"]).body,
            format!("{now}\n")
        );
        assert_eq!(
            without(&format!("Gone here.\n\n{next}\n"), &["Gone"]).body,
            format!("{now}\n")
        );
    }
    assert_eq!(
        without("Stays. Gone here.\n\n## H\n\nSo it is.\n", &["Gone"]).body,
        "Stays.\n\n## H\n\nSo it is.\n"
    );
}

#[test]
fn a_list_closes_the_gap() {
    assert_eq!(
        without("1. a\n2. b\n   more\n3. c\n4. d\n", &["b"]).body,
        "1. a\n2. c\n3. d\n"
    );
    assert_eq!(
        without("- a\n  - b\n    - c\n- d\n", &["a"]).body,
        "- b\n  - c\n- d\n"
    );
    assert_eq!(without("- a:\n  - b\n- d\n", &["b"]).body, "- d\n");
    assert_eq!(
        without("- **Tests.** One. Two.[^1]\n", &["One"]).body,
        "- **Tests.** Two.[^1]\n"
    );
    assert_eq!(without("- **Tests.** One.\n- b\n", &["One"]).body, "- b\n");
}

#[test]
fn a_marker_joins_the_ones_that_are_there() {
    for (body, cited) in [
        ("One[^1].\n", "One[^1][^9].\n"),
        ("One.[^1]\n", "One.[^1][^9]\n"),
        ("One.\n", "One.[^9]\n"),
        ("- a[^9]\n", "- a[^9]\n"),
        ("| h |\n|---|\n| a |\n", "| h |\n|---|\n| a[^9] |\n"),
    ] {
        let cite = Change {
            cite: vec!["9".into()],
            ..Change::default()
        };
        assert_eq!(edit(body, &BTreeMap::from([(0, cite)])).body, cited);
    }
}

/// The Sources list counts them on every draw.
#[test]
fn a_huge_page_of_one_sign_is_read_quickly() {
    for sign in [
        ". ",
        "! ",
        "a. ",
        ". a",
        "A. B",
        ".",
        "[",
        "[[",
        "[^",
        "[^1]",
        "[^1] . ",
        "`",
        "``` ",
        "`a` ",
        "`a`. ",
        "> ",
        "- ",
        "| ",
        "a | ",
        "|\n",
        "- a\n",
        ".\n",
        "*",
        "_. ",
        "\u{201d}. ",
        "(",
        "1. ",
        "é. ",
        "<",
        "](",
    ] {
        let page = sign.repeat(200_000 / sign.len());
        let start = std::time::Instant::now();
        unsourced(&page);
        // It takes under a second each; reading to the end for every sign takes minutes.
        assert!(start.elapsed().as_secs() < 10, "{sign:?}");
    }
}

#[test]
fn stays_protects_a_marked_lead_in_from_colon_tidying() {
    let body = "These rules apply [^s1]:\n\n  - Child runs [^c1].\n";
    let mut changes = std::collections::BTreeMap::new();
    changes.insert(
        1,
        Change {
            becomes: Becomes::Gone,
            cite: Vec::new(),
        },
    );
    let edited = edit_beside(body, &changes, &[true, false]);
    assert_eq!(
        edited.sentences[0].as_deref(),
        Some("These rules apply [^s1]:")
    );
    assert_eq!(edited.sentences[1], None);
    assert_eq!(edited.body, "These rules apply [^s1]:\n");
}
