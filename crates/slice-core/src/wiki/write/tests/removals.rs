//! What the reason check and a lost citation may take out of a page, and how the text reads after it.
use super::*;

const KEPT: &str = "// Parsed files are kept, because parsing one again is slow.\nstruct Cache;\n";

fn cache() -> (Repo, PageRequest) {
    repository(&[("src/cache.rs", KEPT)])
}

fn source() -> Value {
    lines(1, "src/cache.rs", 1, 2)
}

fn sentences_removed(page: &WrittenPage) -> Vec<&str> {
    page.removed.iter().map(|r| r.sentence.as_str()).collect()
}

/// `body` after a check that calls the sentence with the words `says` not stated and proposes `instead`.
fn unstated(body: &str, says: &str, instead: &str) -> WrittenPage {
    let (_repo, request) = cache();
    let checks = vec![entry(says, "not_stated", "", "", instead)];
    written(&request, page(body, &[source()]), &[checks])
}

#[test]
fn a_second_check_about_a_quote_leaves_the_first_ones_not_stated_alone() {
    let (_repo, request) = cache();
    let body = "Files are kept because parsing is slow and the team dislikes databases.[^1] It ends.[^1]\n";
    let stated = |quote: &str| entry("Files are kept", "stated", quote, "src/cache.rs", "");
    let instead = "Files are kept because parsing is slow.";
    let first = vec![
        entry("Files are kept", "not_stated", "", "", instead),
        stated("parsing files is slow"),
    ];
    let answers = [
        (vec![stated("parsing one again is slow")], 1),
        (vec![entry("Files are kept", "behaviour", "", "", "")], 0),
    ];
    for (second, reasons) in answers {
        let page = written(&request, page(body, &[source()]), &[first.clone(), second]);
        assert_eq!(page.body, format!("{instead}[^1] It ends.[^1]\n"));
        assert_eq!(page.removed.len(), 1);
        assert_eq!(page.removed[0].why, RemovedWhy::ReasonNotStated);
        assert_eq!(page.reasons.len(), reasons);
    }
    // Without a second answer, both go: one has no source and the other's words weren't found.
    let page = written(&request, page(body, &[source()]), &[first, vec![]]);
    assert_eq!(page.body, "It ends.[^1]\n");
    assert_eq!(page.removed[0].why, RemovedWhy::ReasonNotStated);
}

#[test]
fn a_lead_in_that_lost_its_citation_keeps_its_words() {
    let (_repo, request) = cache();
    let lost = |body: &str| written(&request, page(body, &[source()]), &[]);
    for (body, now) in [
        (
            "Run the tests first.[^1]\n\nNever do these:[^9]\n\n- Delete the lock file.[^1]\n- Edit it by hand.[^1]\n",
            "Run the tests first.[^1]\n\nNever do these:\n\n- Delete the lock file.[^1]\n- Edit it by hand.[^1]\n",
        ),
        (
            "Never run this[^9]:\n\n```\nrm lock\n```\n",
            "Never run this:\n\n```\nrm lock\n```\n",
        ),
        (
            "Not supported:[^9]\n\n| a |\n|---|\n| b[^1] |\n",
            "Not supported:\n\n| a |\n|---|\n| b[^1] |\n",
        ),
        (
            "- Never:[^9]\n  - Delete it.[^1]\n- End.[^1]\n",
            "- Never:\n  - Delete it.[^1]\n- End.[^1]\n",
        ),
    ] {
        let page = lost(body);
        assert_eq!(page.body, now);
        assert!(page.removed.is_empty(), "{:?}", page.removed);
    }
    // The rest of its paragraph rested on the lost lines too.
    let page = lost("It breaks. Never do these:[^9]\n\n- Delete it.[^1]\n");
    assert_eq!(page.body, "Never do these:\n\n- Delete it.[^1]\n");
    assert_eq!(sentences_removed(&page), ["It breaks."]);
    // With nothing left to introduce it goes, and so does one that introduces nothing.
    let page = lost("Stays.[^1]\n\nNever do these:[^9]\n\n- Delete it.[^8]\n\nAnd so:[^9]\n");
    assert_eq!(page.body, "Stays.[^1]\n");
    let mut removed = sentences_removed(&page);
    removed.sort();
    assert_eq!(removed, ["And so:", "Delete it.", "Never do these:"]);
}

#[test]
fn a_removed_lead_in_takes_what_it_introduced() {
    let gone = |body: &str| {
        let page = unstated(body, "because", "");
        assert!(
            page.removed
                .iter()
                .all(|r| r.why == RemovedWhy::ReasonNotStated && r.instead.is_empty())
        );
        let removed: Vec<String> = sentences_removed(&page)
            .into_iter()
            .map(str::to_owned)
            .collect();
        (page.body, removed)
    };
    let list = "Start.[^1]\n\nNever do these, because they corrupt it:\n\n- Delete the lock.[^1]\n\n  ```\n  rm lock\n  ```\n- Edit it.\n\nEnd.[^1]\n";
    let (body, removed) = gone(list);
    assert_eq!(body, "Start.[^1]\n\nEnd.[^1]\n");
    assert_eq!(
        removed,
        [
            "Never do these, because they corrupt it:",
            "```\n  rm lock\n  ```",
            "Delete the lock.[^1]",
            "Edit it.",
        ]
    );
    let (body, removed) = gone(
        "Start.[^1]\n\nNot these, because they fail:\n\n| a |\n|---|\n| b[^1] |\n\nNever run this, for fun, because:\n",
    );
    assert_eq!(body, "Start.[^1]\n\nNever run this, for fun, because:\n");
    assert_eq!(removed, ["Not these, because they fail:", "| b[^1] |"]);
    let (body, removed) =
        gone("Start.[^1]\n\nNever run this, because it fails:\n\n```\nrm lock\n```\n");
    assert_eq!(body, "Start.[^1]\n");
    assert_eq!(
        removed,
        ["Never run this, because it fails:", "```\nrm lock\n```"]
    );
    let (body, removed) =
        gone("Start.[^1]\n\n- Never, because it fails:\n  - Delete it.\n- End.[^1]\n");
    assert_eq!(body, "Start.[^1]\n\n- End.[^1]\n");
    assert_eq!(removed, ["Never, because it fails:", "Delete it."]);
}

#[test]
fn a_removed_lead_in_takes_what_stands_inside_the_items() {
    let lead = "Never do these, because they corrupt it:";
    let left = |list: &str| {
        let body = format!("Start.[^1]\n\n{lead}\n\n{list}");
        let page = unstated(&body, "because", "");
        let along = sentences_removed(&page).len() - 1;
        let (_, left) = page.body.split_once("Start.[^1]\n").unwrap();
        (left.trim_start_matches('\n').to_owned(), along)
    };
    for (list, rest, along) in [
        (
            "1. Delete the lock.[^1]\n\n   It holds the state.[^1]\n\n2. Edit it.[^1]\n",
            "",
            3,
        ),
        (
            "- Delete these:\n\n  | a |\n  |---|\n  | b[^1] |\n  | c |\n\n- Edit it.[^1]\n",
            "",
            4,
        ),
        (
            "- Delete it.\n\n\tIt holds the state.\n\n  ```\n  rm a\n  ```\n\n  Then this.\n- Edit it.\n\nEnd.[^1]\n",
            "End.[^1]\n",
            5,
        ),
        // What isn't inside an item isn't the list's.
        ("  - Delete it.\n\n  It ends.[^1]\n", "  It ends.[^1]\n", 1),
        (
            "- Delete it.\n\n| a |\n|---|\n| b[^1] |\n",
            "| a |\n|---|\n| b[^1] |\n",
            1,
        ),
        ("- Delete it.\n\n> It ends.[^1]\n", "> It ends.[^1]\n", 1),
        (
            "1. Delete it.\n\n   > It holds the state.\n\n2. Edit it.\n",
            "",
            3,
        ),
        // Code without an indent stands between two items, not after the list.
        ("1. Delete it.\n\n```\nrm a\n```\n\n2. Edit it.\n", "", 3),
        (
            "1. Delete it.\n\n```\nrm a\n```\n\nEnd.[^1]\n",
            "```\nrm a\n```\n\nEnd.[^1]\n",
            1,
        ),
        ("```\nrm a\n```\n\n```\nrm b\n```\n", "```\nrm b\n```\n", 1),
    ] {
        assert_eq!(left(list), (rest.to_owned(), along), "{list}");
    }
    // The same under an item, whose own next paragraph stays.
    let page = unstated(
        "- Never, because it fails:\n  - Delete it.\n\n    It holds the state.\n\n  It ends.[^1]\n- End.[^1]\n",
        "because",
        "",
    );
    assert_eq!(page.body, "  It ends.[^1]\n- End.[^1]\n");
    assert_eq!(
        sentences_removed(&page),
        [
            "Never, because it fails:",
            "Delete it.",
            "It holds the state."
        ]
    );
}

#[test]
fn a_lead_in_inside_an_item_leaves_the_outer_list() {
    let page = unstated(
        "- Step one.[^1]\n\n  Never do these, because they fail:\n  - Delete it.\n- Step two.[^1]\n\n  It needs a key.[^1]\n- Step three.[^1]\n",
        "because",
        "",
    );
    assert_eq!(
        sentences_removed(&page),
        ["Never do these, because they fail:", "Delete it."]
    );
    assert!(
        page.body
            .contains("- Step two.[^1]\n\n  It needs a key.[^1]\n- Step three.[^1]\n"),
        "{}",
        page.body
    );
}

#[test]
fn a_marker_that_closes_an_open_bracket_moves_no_sentence() {
    let (_repo, request) = cache();
    let body = "It starts.[^1]\n\nShell tests open with [[ here. Files are kept because parsing is slow. Trees are kept because parsing is slow.\n";
    let says = |sentence| {
        entry(
            sentence,
            "stated",
            "parsing one again is slow",
            "src/cache.rs",
            "",
        )
    };
    let checks = vec![says("Files are kept"), says("Trees are kept")];
    let page = written(&request, page(body, &[source()]), &[checks.clone(), checks]);
    assert!(page.body.starts_with("It starts.[^1]\n"), "{}", page.body);
    for removed in sentences_removed(&page) {
        assert!(removed.contains("because"), "{removed}");
    }
}

#[test]
fn a_reason_gets_the_source_that_went_along_with_a_lead_in() {
    let (_repo, request) = cache();
    let body = "- Never do these, because they corrupt the index:\n  - Delete the lock file.[^1]\n  - Edit the cache.\n- Parsed files are kept, because parsing one again is slow.\n";
    let quote = "parsing one again is slow";
    let checks = vec![
        entry("Never do these", "not_stated", "", "", ""),
        entry("Parsed files", "stated", quote, "src/cache.rs", ""),
    ];
    let page = written(&request, page(body, &[source()]), &[checks]);
    assert_eq!(
        page.body,
        "- Parsed files are kept, because parsing one again is slow.[^1]\n"
    );
    assert_eq!((page.reasons.len(), page.sources.len()), (1, 1));
    assert_eq!(page.removed.len(), 3);
}

#[test]
fn a_reason_that_went_along_is_not_cited() {
    let (_repo, request) = cache();
    let body = "Start.[^1]\n\nNever do these, for fun:\n\n- Files are kept, because parsing one again is slow.\n- Edit it.[^1]\n";
    let quote = "parsing one again is slow";
    let checks = vec![
        entry("Never do these", "not_stated", "", "", ""),
        entry("Files are kept", "stated", quote, "src/cache.rs", ""),
    ];
    let page = written(&request, page(body, &[source()]), &[checks]);
    assert_eq!(page.body, "Start.[^1]\n");
    assert!(page.reasons.is_empty());
    assert_eq!(page.removed.len(), 3);
}

#[test]
fn every_lost_quote_of_a_sentence_needs_an_answer() {
    let (_repo, request) = cache();
    let body = "Files are kept because parsing is slow and because the team dislikes databases.[^1] It ends.[^1]\n";
    let says = |verdict, quote| entry("Files are kept", verdict, quote, "src/cache.rs", "");
    let first = vec![
        says("stated", "parsing files is slow"),
        says("stated", "the team dislikes databases"),
    ];
    let right = says("stated", "parsing one again is slow");
    for (second, kept) in [
        (vec![right.clone()], false),
        (vec![says("behaviour", "")], false),
        (vec![right.clone(), says("behaviour", "")], true),
        (vec![right.clone(), right.clone()], true),
        (vec![right.clone(), says("not_stated", "")], false),
    ] {
        let (worked, asked) = run(&request, page(body, &[source()]), &[first.clone(), second]);
        let page = worked.result.unwrap();
        assert_eq!(page.body.starts_with("Files are kept"), kept);
        assert_eq!(page.removed.is_empty(), kept);
        assert!(asked[2].prompt.contains("one entry for each quote"));
    }
    // What it says may stay does.
    for (verdict, quote) in [
        ("stated", "parsing one again is slow"),
        ("stated", "nowhere"),
        ("not_stated", ""),
    ] {
        let one = entry(
            "Files are kept",
            verdict,
            quote,
            "src/cache.rs",
            "Files are kept.",
        );
        let page = written(
            &request,
            page(body, &[source()]),
            &[first.clone(), vec![one]],
        );
        assert_eq!(page.body, "Files are kept.[^1] It ends.[^1]\n");
        assert_eq!(page.removed.len(), 1);
    }
    // The same words twice are one quote.
    let twice = vec![first[0].clone(), first[0].clone()];
    let page = written(&request, page(body, &[source()]), &[twice, vec![right]]);
    assert!(page.removed.is_empty());
}

#[test]
fn a_shortened_lead_in_still_introduces() {
    for instead in ["Never do these:", "Never do these", "Never do these."] {
        let page = unstated(
            "Never do these, because they corrupt it:[^1]\n\n- Delete the lock.[^1]\n",
            "because",
            instead,
        );
        assert_eq!(page.body, "Never do these:[^1]\n\n- Delete the lock.[^1]\n");
    }
}

#[test]
fn a_shorter_sentence_never_says_the_opposite() {
    for (sentence, instead) in [
        (
            "The cache is not by default shared between windows, to keep it simple.",
            "The cache is shared between windows.",
        ),
        (
            "It can retry but it can not fail, because of the lock.",
            "It can fail.",
        ),
        (
            "The job retries only when the flag is set, because retries are costly.",
            "The job retries.",
        ),
        (
            "If the flag is set, the job retries, because it can.",
            "The job retries.",
        ),
        (
            "It does _not_ retry, because that is costly.",
            "It does retry.",
        ),
        ("It hardly retries, because that is costly.", "It retries."),
        (
            "It barely or rarely ever retries, for speed.",
            "It retries.",
        ),
        (
            "The job retries, but not on Windows, for speed.",
            "The job retries.",
        ),
        (
            "It retries, unless the flag is set, for speed.",
            "It retries.",
        ),
        // An opening clause doesn't part "do not" from what it forbids.
        (
            "In general, do not delete the lock file, because it corrupts the index.",
            "In general, delete the lock file.",
        ),
        (
            "Keep the lock file, do not delete the cache, because it is slow.",
            "Keep the lock file, delete the cache.",
        ),
        (
            "For now, you should not edit the file, because it is generated.",
            "For now, edit the file.",
        ),
        (
            "In general, do not, under any circumstances, delete it, because it is slow.",
            "In general, delete it.",
        ),
        (
            "In general, do not stop, restart or delete the job, because it is slow.",
            "In general, restart or delete the job.",
        ),
        (
            "The job is slow, so do not, ever, delete it.",
            "The job is slow, delete it.",
        ),
    ] {
        let page = unstated(&format!("Start.[^1] {sentence}[^1]\n"), sentence, instead);
        assert_eq!(page.body, "Start.[^1]\n", "{sentence}");
    }
    // A whole clause with its "not" may go.
    for (sentence, instead) in [
        (
            "It keeps files, because parsing does not get faster.",
            "It keeps files.",
        ),
        (
            "It keeps files because nothing else is fast.",
            "It keeps files.",
        ),
        (
            "The cache (which never shrinks, for speed) holds files.",
            "The cache holds files.",
        ),
        (
            "It does not retry, because that is not cheap.",
            "It does not retry.",
        ),
        (
            "It is small — so it can't fail — and quick.",
            "It is small and quick.",
        ),
        (
            "The upload is retried, because the first try often fails, and then logged.",
            "The upload is retried, and then logged.",
        ),
        (
            "Slice makes a config, since there is none, and saves it.",
            "Slice makes a config, and saves it.",
        ),
    ] {
        let page = unstated(&format!("Start.[^1] {sentence}[^1]\n"), sentence, instead);
        assert_eq!(page.body, format!("Start.[^1] {instead}[^1]\n"));
    }
}

#[test]
fn a_declared_reason_belongs_to_the_sentence_that_fits_it_best() {
    let (_repo, request) = repository(&[
        ("src/cache.rs", KEPT),
        ("docs/ci.md", "Run the tests before you push: CI is slow.\n"),
    ]);
    let sentence = "Run the tests before you push, because CI is slow.";
    let sources = [source(), lines(2, "docs/ci.md", 1, 1)];
    for declared in [
        sentence,
        "Run the tests before you push, because CI is slow. It ends.",
    ] {
        let mut reply = page(
            &format!("- Run the tests\n- It holds files.[^1]\n\n{sentence}[^2] It ends.[^1]\n"),
            &sources,
        );
        reply["reasons"] = json!([{"text": declared, "source": 2, "quote": "CI is slow"}]);
        reply["unsourced"] = json!([]);
        let page = written(&request, reply, &[]);
        assert!(page.body.starts_with("- Run the tests\n"), "{}", page.body);
        assert_eq!(page.reasons.len(), 1);
        assert_eq!(page.reasons[0].text, sentence);
    }
    // What the job flags is the sentence it copied, not one whose words it holds.
    let mut reply = page(
        &format!("- Run the tests\n- It holds files.[^1]\n\n{sentence}[^2]\n"),
        &sources,
    );
    reply["unsourced"] = json!([sentence]);
    let page = written(&request, reply, &[]);
    assert_eq!(page.body, "- Run the tests\n- It holds files.[^1]\n");
}

#[test]
fn what_is_left_of_a_paragraph_never_becomes_a_block() {
    for next in [
        "```x``` holds it.[^1]",
        "- x holds it.[^1]",
        "> 5 files are held.[^1]",
        "# holds it.[^1]",
    ] {
        let page = unstated(
            &format!("Kept for speed. {next}\n\nThe end.[^1]\n"),
            "Kept for speed",
            "",
        );
        // Whether the splitter takes it for a sentence of its own or not, it's gone or as it was.
        assert_eq!(page.body, "The end.[^1]\n", "{next}");
        let text: Vec<String> = page.removed.iter().map(|r| r.sentence.clone()).collect();
        assert_eq!(text.join(" "), format!("Kept for speed. {next}"));
    }
}
