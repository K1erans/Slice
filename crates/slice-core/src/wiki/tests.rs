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
        changes: vec![Change {
            old: "5 s".into(),
            new: "8 s [^2]".into(),
            reason: "Refund batches timed out".into(),
            pr: Some(1524),
            sources: vec!["2".into()],
        }],
        written: written(1524),
        at: 200,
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
    assert!(page.accept(&offered, text("Times out after 8 s [^2].\n"), by("kk", 300)));
    assert_eq!(page.owner(), Owner::AutoWiki);
    assert_eq!(page.current().origin, Origin::Accepted(written(1524)));
    assert_eq!(page.current().author, "kk");
    assert_eq!(page.proposal, None);
    assert!(
        !page.accept(&offered, text("Twice"), by("kk", 400)),
        "nothing is pending any more"
    );

    page.edit(text("Mine.\n"), by("kk", 500));
    let offered = proposal(&page);
    page.proposal = Some(offered.clone());
    assert!(page.accept(&offered, text("Mine, 8 s.\n"), by("kk", 600)));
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
        change: proposal(&page).changes.remove(0),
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
    assert!(!page.accept(&seen, text("8 s\n"), by("kk", 300)));
    assert_eq!(page, before, "the newer one still waits");
}
