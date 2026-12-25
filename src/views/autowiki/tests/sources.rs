//! What a generated page rests on, in the reader: its numbers, its Sources list and whose page it is.

use std::time::Instant;

use super::setup_screens::{at, click, rect, says};
use super::*;
use crate::local::tests::{open_local_after, settle};
use slice_core::fixture::Repo;
use slice_core::wiki::{Lines, Source, Written};

/// Frames until `done`, for something a thread reads.
fn wait(rt: &mut Runtime<State>, done: impl Fn(&Runtime<State>) -> bool) {
    let start = Instant::now();
    while !done(rt) {
        assert!(start.elapsed().as_secs() < 15, "nothing came");
        std::thread::sleep(std::time::Duration::from_millis(5));
        rt.frame(0.05);
    }
    run(rt, 0.3);
}

/// A repository with `src/a file.rs`, its origin on GitHub, and a page AutoWiki wrote about it on screen.
fn cited(repo: &Repo) -> Runtime<State> {
    std::fs::create_dir_all(repo.root.join("src")).unwrap();
    let text: String = (1..=30).map(|n| format!("let line_{n} = {n};\n")).collect();
    std::fs::write(repo.root.join("src/a file.rs"), text).unwrap();
    repo.git(&["add", "."]);
    repo.git(&["commit", "-m", "Add a file"]);
    repo.git(&["remote", "add", "origin", "https://github.com/acme/pay.git"]);
    let commit = repo.git(&["rev-parse", "HEAD"]).trim().to_owned();
    // What is on disk now isn't what the page describes.
    std::fs::write(repo.root.join("src/a file.rs"), "changed\n").unwrap();
    let mut rt = open_local_after(repo, |_| {});
    rt.update(|s, _| {
        s.navigate(Route::AutoWiki);
        let lines = |path: &str| {
            Source::Code(Lines {
                path: path.into(),
                start: 10,
                end: 12,
                hash: String::new(),
                commit: commit.clone(),
            })
        };
        let mut page = Page::new(
            PageId(7),
            "Engineering",
            0,
            Text {
                title: "Lines".into(),
                body: "It counts.[^x] It is gone.[^y]\n".into(),
                summary: String::new(),
            },
            Signed {
                name: "AutoWiki".into(),
                initials: "AW".into(),
                at: now(),
            },
            Origin::AutoWiki(Written {
                prs: Vec::new(),
                commit: commit.clone(),
                tool: slice_core::harness::Harness::Codex,
                model: None,
            }),
        );
        page.sources = [
            ("x".to_owned(), lines("src/a file.rs")),
            ("y".to_owned(), lines("src/gone.rs")),
        ]
        .into();
        page.baseline = Some(commit);
        s.autowiki.pages = vec![page];
    });
    settle(&mut rt);
    rt
}

#[test]
fn a_file_source_opens_its_lines_as_they_were() {
    let repo = Repo::new();
    let mut rt = cited(&repo);
    click(&mut rt, "autowiki/source/x/row");
    wait(&mut rt, |rt| rt.find("autowiki/source/x/line/10").is_some());
    assert!(says(&rt, "let line_12 = 12;"));
    assert!(
        says(&rt, "let line_7 = 7;") && !says(&rt, "let line_6 = 6;"),
        "with a few around them"
    );
    wait(&mut rt, |rt| rt.find("autowiki/source/x/web").is_some());
    click(&mut rt, "autowiki/source/x/row");
    assert!(rt.find("autowiki/source/x/line/10").is_none());
}

#[test]
fn a_source_that_cant_be_read_says_why() {
    let repo = Repo::new();
    let mut rt = cited(&repo);
    click(&mut rt, "autowiki/source/y/row");
    wait(&mut rt, |rt| {
        says(
            rt,
            "Slice can't read that file at the commit the page cites.",
        )
    });
}

#[test]
fn a_number_brings_its_source_into_view_and_marks_it() {
    let mut rt = at(sources::scene_page);
    assert!(says(&rt, "money through the ledger.¹"));
    assert!(
        says(&rt, "so a retry can't pay twice.²\u{2009}³"),
        "in a list"
    );
    assert!(
        says(&rt, "The runbook says how to release it by hand.⁴"),
        "in a table"
    );
    let shown = |rt: &Runtime<State>| {
        let r = rect(rt, "autowiki/source/6");
        r[1] >= 0.0 && r[1] + r[3] <= 900.0
    };
    assert!(!shown(&rt), "it starts below the fold");
    let before = rt.state.autowiki_ui.current;
    rt.update(|s, tx| sources::follow(s, "source:6", tx));
    run(&mut rt, 1.0);
    assert!(shown(&rt));
    assert_eq!(rt.state.autowiki_ui.current, before);
    // A page link still opens its page.
    rt.update(|s, tx| sources::follow(s, "page:Overview", tx));
    run(&mut rt, 0.2);
    assert_eq!(current(&rt.state).map(|p| p.title()), Some("Overview"));
}

#[test]
fn a_source_says_what_it_is() {
    let rt = at(sources::scene_page);
    for words in [
        "#1391",
        "4be07d5",
        "Note from kk, 23 Dec 2026",
        "docs/runbooks/refund-failures.md",
        ":22-30",
    ] {
        assert!(says(&rt, words), "{words}");
    }
    assert!(says(
        &rt,
        "The repository doesn't answer: How long does a customer wait for a refund?"
    ));
    assert!(says(&rt, "no source"), "how many statements cite nothing");
}

#[test]
fn markers_stay_out_of_search_results_and_page_links() {
    let mut rt = at(sources::scene_page);
    rt.update(|s, _| s.autowiki_ui.search = TextEdit::new("finance closes"));
    run(&mut rt, 0.2);
    assert!(says(&rt, "Finance closes the books"));
    assert!(!says(&rt, "[^"));
}

#[test]
fn search_and_the_rail_treat_a_marker_as_the_text_does() {
    let mut rt = at(sources::scene_page);
    let id = page_id(&rt.state, "Refunds");
    let body = "## Paid out [^1]\n\nMoney back.[^1]\n\n## Notes[^99]\n\nOdd one.[^99] `x[^1]`\n\n## [^2]\n\n## Last\n";
    rt.update(|s, _| {
        let page = s.autowiki.pages.iter_mut().find(|p| p.id == id).unwrap();
        page.revisions.last_mut().unwrap().body = body.into();
    });
    run(&mut rt, 0.2);
    let rail = |rt: &Runtime<State>, i: usize| {
        let all = rt.elements();
        let key = format!("autowiki/toc/{i}");
        let e = all.iter().find(|e| e.key.as_deref() == Some(&key));
        e.and_then(|e| e.label.clone()).unwrap_or_default()
    };
    assert_eq!(rail(&rt, 0), "Paid out");
    assert_eq!(rail(&rt, 1), "Notes[^99]");
    assert_eq!(rail(&rt, 3), "Last", "a heading of nothing but a number counts");

    let mut found = |words: &str| {
        rt.update(|s, _| s.autowiki_ui.search = TextEdit::new(words));
        run(&mut rt, 0.2);
        let page = visible(&rt.state).into_iter().find(|p| p.id == id)?;
        list::snippet(&sources::unnumbered(page), words)
    };
    assert_eq!(found("[^99]").as_deref(), Some("Notes[^99]"));
    assert_eq!(found("money b").as_deref(), Some("Money back."));
    assert_eq!(found("odd").as_deref(), Some("Odd one.[^99] x[^1]"), "code");
    assert_eq!(found("back.[^"), None, "nobody sees that marker");
}

#[test]
fn githubs_links_are_looked_for_again_after_a_failure() {
    let repo = Repo::new();
    repo.git(&["remote", "add", "origin", "https://github.com/acme/pay.git"]);
    let mut rt = at(sources::scene_page);
    let host = crate::remote::Host::parse("wiki-unreachable").unwrap();
    let path = "/srv/app".into();
    rt.update(|s, _| {
        s.local.set_location(Some(crate::local::Location::Remote { host, path }));
        s.autowiki_ui.reader.github = sources::GitHub::Unread;
        let other = page_id(s, "Overview");
        open_page(s, other);
    });
    run(&mut rt, 0.2);
    let id = page_id(&rt.state, "Refunds");
    rt.update(|s, _| open_page(s, id));
    rt.frame(0.02);
    let looking = |rt: &Runtime<State>| {
        matches!(rt.state.autowiki_ui.reader.github, sources::GitHub::Running(_))
    };
    wait(&mut rt, |rt| !looking(rt));

    // The next page finds it.
    let root = repo.root.clone();
    rt.update(|s, _| {
        s.local.set_location(Some(crate::local::Location::Local(root)));
        let other = page_id(s, "Overview");
        open_page(s, other);
    });
    run(&mut rt, 0.2);
    rt.update(|s, _| open_page(s, id));
    wait(&mut rt, |rt| {
        let github = &rt.state.autowiki_ui.reader.github;
        matches!(github, sources::GitHub::Read(Some(name)) if name == "acme/pay")
    });
}

#[test]
fn a_marker_without_a_source_is_drawn_as_typed() {
    let mut rt = at(sources::scene_page);
    let id = page_id(&rt.state, "Refunds");
    rt.update(|s, _| {
        let page = s.autowiki.pages.iter_mut().find(|p| p.id == id).unwrap();
        page.revisions.last_mut().unwrap().body = "Known.[^1] Unknown.[^99]\n".into();
    });
    run(&mut rt, 0.2);
    assert!(says(&rt, "Known.¹ Unknown.[^99]"));
}

#[test]
fn the_preview_draws_the_same_numbers() {
    let mut rt = at(sources::scene_page);
    rt.update(|s, _| {
        let mut editor = current(s).map(Editor::edit).unwrap();
        editor.tab = Tab::Preview;
        s.autowiki_ui.editor = Some(editor);
    });
    run(&mut rt, 0.2);
    assert!(says(&rt, "money through the ledger.¹"));
}

#[test]
fn a_page_says_whose_it_is() {
    let mut rt = at(sources::scene_page);
    assert!(says(&rt, "Managed by AutoWiki"));
    assert!(says(&rt, "From main at") && says(&rt, "a1b2c3d"));
    let id = page_id(&rt.state, "Refunds");
    rt.update(|s, _| {
        let page = s.autowiki.pages.iter_mut().find(|p| p.id == id).unwrap();
        let text = Text {
            title: "Refunds".into(),
            body: "Mine now.\n".into(),
            summary: String::new(),
        };
        page.edit(
            text,
            Signed {
                name: "kk".into(),
                initials: "KK".into(),
                at: now(),
            },
        );
    });
    run(&mut rt, 0.2);
    assert!(says(&rt, "Your page") && !says(&rt, "Managed by AutoWiki"));

    let by_hand = open_on("Home");
    assert!(by_hand.find("autowiki/provenance").is_none());
    assert!(by_hand.find("autowiki/sources").is_none());
}

#[test]
fn history_shows_which_tool_wrote_a_revision() {
    let rt = at(sources::scene_history);
    assert!(says(&rt, "AutoWiki with Claude Code"));
    assert!(says(&rt, "sam · 1 min ago"));
}
