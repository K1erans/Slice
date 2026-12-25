use super::proposal::apply;
use super::*;

fn by(name: &str, at: u64) -> Signed {
    Signed {
        name: name.into(),
        initials: "XX".into(),
        at,
    }
}

fn text(body: &str) -> Text {
    Text {
        title: "Ledger".into(),
        body: body.into(),
        summary: String::new(),
    }
}

fn written(pr: u32) -> Written {
    Written {
        prs: vec![pr],
        commit: "4f2a9c1".into(),
        tool: Harness::Claude,
        model: None,
    }
}

/// A page AutoWiki wrote and still manages.
fn managed() -> Page {
    Page::new(
        PageId(7),
        "Engineering",
        0,
        text("Times out after 5 s.\n"),
        by("AutoWiki", 100),
        Origin::AutoWiki(written(1)),
    )
}

fn proposal(page: &Page) -> Proposal {
    Proposal {
        base: page.current().id,
        what: Offered::Edit(edits("5 s", "8 s [^2]")),
        reason: "Refund batches timed out".into(),
        written: written(1524),
        before: Some("4f2a9c1".into()),
        at: 200,
    }
}

fn edits(old: &str, new: &str) -> Edits {
    Edits {
        changes: vec![change(old, new)],
        sources: BTreeMap::from([("2".into(), Source::PullRequest { number: 1524 })]),
        reasons: Vec::new(),
    }
}

fn change(old: &str, new: &str) -> Change {
    Change {
        old: old.into(),
        new: new.into(),
        pr: Some(1524),
        sources: vec!["2".into()],
    }
}

#[test]
fn a_page_someone_made_is_theirs() {
    let page = Page::new(
        PageId(1),
        NEW_GROUP,
        0,
        text(""),
        by("kk", 1),
        Origin::Person,
    );
    assert_eq!(page.owner(), Owner::You);
}

#[test]
fn an_edit_makes_a_managed_page_yours() {
    let mut page = managed();
    assert_eq!(page.owner(), Owner::AutoWiki);
    page.edit(text("Mine.\n"), by("kk", 200));
    assert_eq!(page.owner(), Owner::You);
    assert_eq!(page.current().origin, Origin::Person);
    assert_eq!((page.current().id, page.current().at), (2, 200));
    let before = page.clone();
    assert!(!page.write(text("Again.\n"), by("AutoWiki", 300), written(2)));
    assert_eq!(page, before, "AutoWiki never saves over it");
}

#[test]
fn a_restore_makes_a_managed_page_yours_and_says_what_it_brought_back() {
    let mut page = managed();
    page.write(
        text("Times out after 8 s.\n"),
        by("AutoWiki", 200),
        written(2),
    );
    assert!(page.restore(1, by("kk", 300)));
    assert_eq!(page.body(), "Times out after 5 s.\n");
    assert_eq!(page.current().origin, Origin::Restored { revision: 1 });
    assert_eq!(page.current().summary, "Restore revision 1 (AutoWiki)");
    assert_eq!(page.owner(), Owner::You);
}

#[test]
fn restoring_the_current_or_a_missing_revision_does_nothing() {
    let mut page = managed();
    let before = page.clone();
    assert!(!page.restore(1, by("kk", 300)));
    assert!(!page.restore(9, by("kk", 300)));
    assert_eq!(page, before);
}

#[test]
fn accepting_a_proposal_leaves_the_owner_as_it_was() {
    let mut page = managed();
    let offered = proposal(&page);
    page.proposal = Some(offered.clone());
    assert!(page.accept(&offered, by("kk", 300)));
    assert_eq!(page.body(), "Times out after 8 s [^2].\n");
    assert_eq!(page.sources["2"], Source::PullRequest { number: 1524 });
    assert_eq!(page.owner(), Owner::AutoWiki);
    assert_eq!(page.current().origin, Origin::Accepted(written(1524)));
    assert_eq!(page.current().author, "kk");
    assert_eq!(page.proposal, None);
    assert!(
        !page.accept(&offered, by("kk", 400)),
        "nothing is pending any more"
    );

    page.edit(text("Mine, 5 s.\n"), by("kk", 500));
    let offered = proposal(&page);
    page.proposal = Some(offered.clone());
    assert!(page.accept(&offered, by("kk", 600)));
    assert_eq!(page.owner(), Owner::You, "still yours after accepting");
}

#[test]
fn handing_a_page_back_lets_autowiki_manage_it_until_the_next_edit() {
    let mut page = managed();
    page.edit(text("Mine.\n"), by("kk", 200));
    page.hand_back("kk", 250);
    assert_eq!(page.owner(), Owner::AutoWiki);
    page.write(text("AutoWiki's.\n"), by("AutoWiki", 300), written(3));
    assert_eq!(page.owner(), Owner::AutoWiki);
    assert!(page.restore(2, by("kk", 400)));
    assert_eq!(page.owner(), Owner::You);
    page.hand_back("kk", 500);
    assert_eq!(
        page.owner(),
        Owner::AutoWiki,
        "handing back again counts from now"
    );
}

#[test]
fn everything_on_a_page_survives_its_file() {
    let mut page = managed();
    page.edit(text("Mine [^1] [^2] [^n].\n"), by("kk", 200));
    assert!(page.restore(1, by("kk", 300)));
    page.hand_back("kk", 350);
    page.questions = vec![
        Question::Default(DefaultId::GettingStarted),
        Question::Own("How long is the timeout?".into()),
    ];
    page.baseline = Some("4f2a9c1".into());
    let lines = Lines {
        path: "src/config/ledger.ts".into(),
        start: 3,
        end: 9,
        hash: "abc".into(),
        commit: "4f2a9c1".into(),
    };
    let note = Note {
        text: "Finance asked for it.".into(),
        by: "kk".into(),
        on: "2026-12-23".into(),
    };
    page.sources = [
        ("1", Source::Code(lines.clone())),
        ("2", Source::PullRequest { number: 1524 }),
        (
            "3",
            Source::Commit {
                id: "4f2a9c1".into(),
            },
        ),
        (
            "d",
            Source::Document(Lines {
                path: "README.md".into(),
                ..lines.clone()
            }),
        ),
        ("n", Source::Note(note)),
    ]
    .map(|(id, source)| (id.to_owned(), source))
    .into();
    page.proposal = Some(proposal(&page));
    page.rejected = vec![Rejection {
        what: Rejected::Change(change("5 s", "8 s [^2]")),
        cited: vec![Source::PullRequest { number: 1524 }],
        why: Some("Not yet".into()),
        by: "kk".into(),
        at: 400,
    }];
    let json = serde_json::to_string(&page).unwrap();
    let back: Page = serde_json::from_str(&json).unwrap();
    assert_eq!(
        back,
        Page {
            id: PageId(0),
            ..page
        },
        "only the id is left to the file's name"
    );
}

#[test]
fn a_page_with_only_a_persons_edits_needs_no_other_fields() {
    let json = r#"{"group":"Other pages","order":0,"revisions":[{"id":1,"title":"Home","body":"Hi\n",
        "author":"kk","author_initials":"KK","at":5,"summary":"Create Home","origin":"person"}]}"#;
    let page: Page = serde_json::from_str(json).unwrap();
    assert_eq!(page.check(), Ok(()));
    assert_eq!((page.title(), page.owner()), ("Home", Owner::You));
    let keys = serde_json::to_value(&page).unwrap();
    assert_eq!(
        keys.as_object().unwrap().len(),
        3,
        "and writes none: {keys}"
    );
}

#[test]
fn a_waiting_question_from_before_tries_were_kept_is_untried() {
    let mut page = managed();
    page.unanswered = vec!["Why 5 s?".into()];
    let json = serde_json::to_string(&page).unwrap();
    assert!(!json.contains("tried"), "{json}");
    let mut page: Page = serde_json::from_str(&json).unwrap();
    assert!(page.untried());
    page.tried = vec!["WHY 5 S?".into()];
    let page: Page = serde_json::from_str(&serde_json::to_string(&page).unwrap()).unwrap();
    assert!(!page.untried());
}

#[test]
fn a_page_without_usable_revisions_is_refused() {
    let mut page = managed();
    page.edit(text("Two"), by("kk", 2));
    page.revisions[0].id = 2;
    assert!(page.check().is_err(), "two revisions with one id");
    page.revisions.clear();
    assert!(page.check().is_err());
}

#[test]
fn page_ids_have_one_spelling() {
    let id = PageId(0xab);
    assert_eq!(id.to_string(), "00000000000000ab");
    assert_eq!(PageId::try_from(id.to_string()), Ok(id));
    for wrong in [
        "",
        "ab",
        "00000000000000AB",
        "+0000000000000ab",
        "../../../etc/pass",
        "000000000000000ab",
    ] {
        assert!(PageId::try_from(wrong.to_owned()).is_err(), "{wrong:?}");
    }
}

#[test]
fn ages_read_from_the_stored_time() {
    const MIN: u64 = 60;
    const HOUR: u64 = 60 * MIN;
    const DAY: u64 = 24 * HOUR;
    let now = 1_800_000_000;
    for (secs, says) in [
        (0, "just now"),
        (59, "just now"),
        (MIN, "1 min ago"),
        (59 * MIN, "59 min ago"),
        (HOUR, "1 hour ago"),
        (DAY - 1, "23 hours ago"),
        (DAY, "yesterday"),
        (2 * DAY, "2 days ago"),
        (7 * DAY - 1, "6 days ago"),
        (7 * DAY, "1 week ago"),
        (59 * DAY, "8 weeks ago"),
        (60 * DAY, "2 months ago"),
        (364 * DAY, "12 months ago"),
        (365 * DAY, "1 year ago"),
        (800 * DAY, "2 years ago"),
    ] {
        assert_eq!(age(now - secs, now), says, "{secs} s");
    }
    assert_eq!(age(now + DAY, now), "just now", "the clock went back");
}

#[test]
fn links_match_names_loosely() {
    for name in [
        "Getting started",
        "getting-started",
        "GETTING_STARTED",
        "  getting   started ",
    ] {
        assert_eq!(link_name(name), "getting started");
    }
    assert!(breaks_links("a | b") && breaks_links("[[a") && breaks_links("a]]"));
    assert!(!breaks_links("Runbook: [draft] refunds"));
}

#[test]
fn only_the_proposal_the_person_saw_is_accepted() {
    let mut page = managed();
    let seen = proposal(&page);
    page.proposal = Some(Proposal {
        written: written(1525),
        ..seen.clone()
    });
    let before = page.clone();
    assert!(!page.accept(&seen, by("kk", 300)));
    assert_eq!(page, before, "the newer one still waits");
}

#[test]
fn changes_are_made_only_when_each_fits_its_text_once() {
    let two = [change("one", "1"), change("three", "3")];
    assert_eq!(apply("one two three", &two).as_deref(), Some("1 two 3"));
    let swapped = [change("three", "one"), change("one", "3")];
    assert_eq!(apply("one three", &swapped).as_deref(), Some("3 one"), "all at once");
    assert_eq!(apply("as it is", &[]).as_deref(), Some("as it is"));
    for (body, old) in [("one two", "three"), ("one one", "one"), ("aaa", "aa"), ("éé", "é"), ("x", "")] {
        assert_eq!(apply(body, &[change(old, "new")]), None, "{old:?} in {body:?}");
    }
    let overlap = [change("one two", ""), change("two three", "")];
    assert_eq!(apply("one two three", &overlap), None);
}

#[test]
fn a_proposal_a_person_wrote_over_is_dropped_and_its_merges_are_looked_at_again() {
    let mut page = managed();
    page.edit(text("Mine, 5 s, and more.\n"), by("kk", 200));
    page.baseline = Some("old".into());
    page.propose(Proposal { before: page.baseline.clone(), ..proposal(&page) });
    page.settle("new", Anchors::default());
    page.propose(Proposal { before: page.baseline.clone(), ..proposal(&page) });
    page.edit(text("Mine, 5 s, and a word more.\n"), by("kk", 300));
    assert_eq!(page.proposed_body().as_deref(), Some("Mine, 8 s [^2], and a word more.\n"));
    assert!(!page.drop_stale());

    page.edit(text("Mine, however long.\n"), by("kk", 400));
    let seen = page.proposal.clone().unwrap();
    assert!(page.stale() && !page.accept(&seen, by("kk", 500)));
    assert!(page.drop_stale());
    assert_eq!((page.proposal.as_ref(), page.baseline.as_deref()), (None, Some("old")));
    assert_eq!(page.body(), "Mine, however long.\n");
}

#[test]
fn a_typed_marker_never_comes_to_stand_for_a_source_that_was_offered() {
    let mut page = managed();
    page.edit(text("Mine, 5 s.\n"), by("kk", 200));
    page.propose(proposal(&page));
    let seen = page.proposal.clone().unwrap();
    assert!(!page.stale());
    // The offer's new source is number 2.
    page.edit(text("Mine, 5 s. See[^2].\n"), by("kk", 300));
    assert!(page.stale() && !page.accept(&seen, by("kk", 400)));
    assert!(page.restore(2, by("kk", 500)));
    assert!(page.stale(), "revision 3 can be restored too");
    assert_eq!(page.sources, BTreeMap::new());
}

#[test]
fn a_rejection_keeps_what_it_rested_on() {
    let mut page = managed();
    page.edit(text("Mine, 5 s.\n"), by("kk", 200));
    let seen = proposal(&page);
    page.propose(seen.clone());
    assert!(page.reject(&seen, Some("Not yet".into()), "kk", 300));
    assert!(!page.reject(&seen, None, "kk", 300), "only once");
    assert_eq!(page.body(), "Mine, 5 s.\n");
    assert_eq!(page.sources, BTreeMap::new());
    assert_eq!(page.rejected[0].cited, [Source::PullRequest { number: 1524 }]);
}

#[test]
fn an_edited_proposal_is_the_persons_text() {
    let mut page = managed();
    let seen = proposal(&page);
    page.propose(seen.clone());
    assert!(page.accept_edited(&seen, text("Times out after 8 s [^2], I think.\n"), by("kk", 300)));
    assert_eq!((page.owner(), page.proposal.as_ref()), (Owner::You, None));
    assert!(page.sources.contains_key("2"));
}

#[test]
fn autowiki_revises_only_pages_it_manages() {
    let mut page = managed();
    assert!(page.revise(edits("5 s", "8 s [^2]"), "Longer", by("AutoWiki", 200), written(1524)));
    assert_eq!((page.body(), page.owner()), ("Times out after 8 s [^2].\n", Owner::AutoWiki));
    page.edit(text("Mine, 5 s.\n"), by("kk", 300));
    let before = page.clone();
    assert!(!page.revise(edits("5 s", "9 s"), "", by("AutoWiki", 400), written(2)));
    assert_eq!(page, before);
}

#[test]
fn an_archived_page_keeps_everything_and_comes_back() {
    let mut page = managed();
    page.edit(text("Mine.\n"), by("kk", 200));
    page.baseline = proposal(&page).before;
    let before = page.clone();
    let seen = Proposal { what: Offered::Archive, ..proposal(&page) };
    page.propose(seen.clone());
    assert!(page.accept(&seen, by("kk", 300)));
    assert_eq!(page.archived.as_ref().map(|a| a.by.as_str()), Some("kk"));
    assert_eq!(page.revisions, before.revisions);
    assert!(page.unarchive() && !page.unarchive());
    assert_eq!(page, before);
}

#[test]
fn a_new_source_gets_an_id_no_revision_ever_cited() {
    let mut page = managed();
    assert_eq!(page.next_source(), 1);
    page.edit(text("Mine [^7].\n"), by("kk", 200));
    page.edit(text("Mine.\n"), by("kk", 300));
    assert_eq!(page.next_source(), 8);
    page.propose(Proposal { what: Offered::Edit(Edits { sources: BTreeMap::from([("9".into(), Source::PullRequest { number: 1 })]), ..edits("Mine", "Ours") }), ..proposal(&page) });
    assert_eq!(page.next_source(), 10);
}

#[test]
fn an_id_far_above_the_others_is_passed_over() {
    let mut page = managed();
    page.edit(text(&format!("Mine [^7][^{}].\n", u64::MAX)), by("kk", 200));
    assert_eq!(page.next_source(), 8);
    page.sources.insert(u64::MAX.to_string(), Source::PullRequest { number: 1 });
    assert_eq!(page.next_source(), 8);
}

/// AutoWiki offers to archive `page`, and a person accepts.
fn archive(page: &mut Page) {
    let seen = Proposal { what: Offered::Archive, before: page.baseline.clone(), ..proposal(page) };
    page.settle("new", Anchors::default());
    page.propose(seen.clone());
    assert!(page.accept(&seen, by("kk", 300)));
}

#[test]
fn a_page_brought_back_is_looked_at_against_the_merge_that_got_it_archived() {
    let mut page = managed();
    page.baseline = Some("old".into());
    archive(&mut page);
    let mut stored: Page = serde_json::from_str(&serde_json::to_string(&page).unwrap()).unwrap();
    assert!(stored.unarchive());
    assert_eq!(stored.baseline.as_deref(), Some("old"));

    // One archived before Slice kept that stays where it was.
    let mut json = serde_json::to_value(&page).unwrap();
    json["archived"].as_object_mut().unwrap().remove("before");
    let mut older: Page = serde_json::from_value(json).unwrap();
    assert!(older.unarchive());
    assert_eq!(older.baseline.as_deref(), Some("new"));
}

#[test]
fn a_refusal_to_archive_leaves_the_baseline() {
    let mut page = managed();
    page.baseline = Some("old".into());
    let seen = Proposal { what: Offered::Archive, before: page.baseline.clone(), ..proposal(&page) };
    page.settle("new", Anchors::default());
    page.propose(seen.clone());
    page.sources.insert("1".into(), lines("a.rs", 3, 3, "gone", "older"));
    assert!(page.reject(&seen, None, "kk", 300));
    assert_eq!(page.baseline.as_deref(), Some("new"));
    // As they stood when the person refused.
    assert_eq!(page.rejected[0].cited, [lines("a.rs", 3, 3, "gone", "new")]);
}

fn lines(path: &str, start: u32, end: u32, hash: &str, commit: &str) -> Source {
    Source::Code(Lines { path: path.into(), start, end, hash: hash.into(), commit: commit.into() })
}

#[test]
fn a_pages_own_lines_move_along_with_the_wider_ones_of_its_proposal() {
    // The proposal took the comment above line 3 in.
    let own = lines("a.rs", 3, 3, "own", "c1");
    let offered = |now: Source| {
        let mut page = managed();
        page.sources.insert("1".into(), own.clone());
        let mut edits = edits("5 s", "8 s [^2]");
        edits.sources.insert("1".into(), lines("a.rs", 2, 3, "wide", "c2"));
        page.propose(Proposal { what: Offered::Edit(edits), ..proposal(&page) });
        page.settle("c3", Anchors { sources: BTreeMap::from([("1".into(), now.clone())]), reasons: Vec::new() });
        assert_eq!(page.pending().unwrap().sources["1"], now);
        page.sources["1"].clone()
    };
    assert_eq!(offered(lines("b.rs", 12, 13, "wide", "c3")), lines("b.rs", 13, 13, "own", "c3"));
    // They read differently now: which of them are the page's own can't be told, so it cites them all.
    let changed = lines("b.rs", 12, 14, "changed", "c3");
    assert_eq!(offered(changed.clone()), changed);
}

#[test]
fn a_proposal_that_changes_nothing_is_none() {
    let mut page = managed();
    let nothing = [Edits::default(), edits("5 s", "5 s")];
    for edits in nothing {
        let empty = Proposal { what: Offered::Edit(edits), ..proposal(&page) };
        page.propose(proposal(&page));
        assert!(!page.propose(empty.clone()));
        assert_eq!(page.proposal, None);

        // One that was stored all the same is dropped by the next update.
        page.proposal = Some(empty.clone());
        let before = page.clone();
        assert!(!page.accept(&empty, by("kk", 300)));
        assert_eq!(page, before);
        assert!(page.drop_stale());
        assert_eq!((page.proposal.as_ref(), page.revisions.len()), (None, 1));
    }
    assert!(page.propose(proposal(&page)));
}
