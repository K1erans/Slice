//! The Updates list, the marks in the page list and the line under a title.

use super::freshness::{Mark, mark};
use super::setup_screens::{at, click, rect, says, sized};
use super::*;
use crate::autowiki::record::Outcome;
use crate::autowiki::update::{Block, Merges, refreshed};
use crate::autowiki::{Store, new_id};
use crate::github::merged::{Head, Since};
use crate::mock_autowiki::updates::{
    self as sample, ARCHITECTURE, GETTING_STARTED, LEDGER, RUNBOOK,
};
use crate::views::autowiki::updates as screens;
use slice_core::wiki::setup::Updates as When;
use std::sync::{Arc, Mutex};

fn marks(rt: &Runtime<State>) -> Vec<(PageId, Mark)> {
    let pages = rt.state.autowiki.pages.iter();
    pages
        .filter_map(|p| Some((p.id, mark(&rt.state, p)?)))
        .collect()
}

/// The label of what `key` names.
fn label(rt: &Runtime<State>, key: &str) -> String {
    let e = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(key));
    e.unwrap_or_else(|| panic!("{key} is on screen"))
        .label
        .unwrap_or_default()
}

#[test]
fn the_list_marks_the_most_urgent_thing_in_words() {
    let mut rt = at(screens::scene_behind);
    assert_eq!(
        marks(&rt),
        [
            (GETTING_STARTED, Mark::Proposal),
            (ARCHITECTURE, Mark::Behind),
            (LEDGER, Mark::Behind),
            (RUNBOOK, Mark::Behind)
        ]
    );
    assert_eq!(
        label(&rt, &format!("autowiki/page/{ARCHITECTURE}")),
        "Architecture, behind"
    );
    // Failed goes over a proposal, and at work over both.
    rt.update(|s, _| {
        let row = &mut s.autowiki.updates.past[0].1.pages[0];
        assert_eq!(row.id, GETTING_STARTED);
        row.outcome = Outcome::Failed { why: "why".into() };
    });
    assert_eq!(marks(&rt)[0].1, Mark::Failed);
    rt.update(|s, _| s.autowiki.updates.running = Some(Box::new(sample::running(1_800_000_000))));
    assert_eq!(marks(&rt)[0].1, Mark::Updating);
}

#[test]
fn a_page_says_how_current_it_is() {
    let rt = at(screens::scene_current);
    assert!(rt.find("autowiki/current").is_some() && says(&rt, "7c90e2f"));
    let rt = at(screens::scene_behind);
    assert!(says(&rt, "2 merged changes touch this page's sources") && says(&rt, "#1531"));
    assert!(rt.find("autowiki/behind/update").is_some() && rt.find("autowiki/current").is_none());
    let rt = at(screens::scene_failed);
    assert!(says(&rt, "no usable answer") && rt.find("autowiki/failed/update").is_some());
    let rt = at(screens::scene_updating);
    assert!(says(&rt, "AutoWiki is updating this page") && rt.find("autowiki/behind").is_none());
}

#[test]
fn the_updates_open_from_the_foot_of_the_list() {
    let mut rt = at(screens::scene_current);
    click(&mut rt, "autowiki/updates/open");
    assert_eq!(rt.state.autowiki_ui.mode, Mode::Updates);
    assert!(says(&rt, "Everything that merged is checked"));
    // The pages stay beside it, and each row of an update goes to its page.
    click(&mut rt, &format!("autowiki/updates/4/page/{ARCHITECTURE}"));
    assert_eq!(rt.state.autowiki_ui.mode, Mode::Read);
    assert_eq!(current(&rt.state).map(|p| p.id), Some(ARCHITECTURE));
    click(&mut rt, "autowiki/updates/open");
    press(&mut rt, Key::Text("e".into()));
    assert!(
        rt.state.autowiki_ui.editor.is_none(),
        "E has no page to edit here"
    );
    click(&mut rt, "autowiki/updates/close");
    assert_eq!(rt.state.autowiki_ui.mode, Mode::Read);
    // The first wiki's own report is still there.
    click(&mut rt, "autowiki/updates/open");
    rt.update(|_, tx| tx.scroll_into_view("autowiki/updates/first"));
    run(&mut rt, 0.5);
    click(&mut rt, "autowiki/updates/first");
    assert_eq!(rt.state.autowiki_ui.mode, Mode::Run);
}

#[test]
fn an_update_says_what_it_did_to_each_page_and_why() {
    let mut rt = at(screens::scene_list);
    for words in [
        "1 page updated, 1 proposal",
        "Describes the retry flow, which didn't change.",
        "Checked because it cites changed lines of",
        "Change proposed",
        "3 AI jobs",
    ] {
        assert!(says(&rt, words), "{words}");
    }
    assert!(!says(&rt, "no usable answer"), "the others are folded");
    click(&mut rt, "autowiki/updates/3/open");
    assert!(says(&rt, "no usable answer") && says(&rt, "Removed by the checks"));
    assert!(
        !says(&rt, "Describes the retry flow"),
        "one is open at a time"
    );
    click(&mut rt, "autowiki/updates/3/open");
    assert!(!says(&rt, "no usable answer"));

    let rt = at(screens::scene_update_failed);
    assert!(rt.find("autowiki/updates/now").is_some());
    assert!(
        says(&rt, "1 page couldn't be updated"),
        "and it doesn't call the wiki current"
    );
}

#[test]
fn the_card_says_where_things_stand_and_what_to_do() {
    type Scene = fn(&mut State);
    let cases: [(Scene, &str, &[&str]); 15] = [
        (screens::scene_due, "Updates in 8 min", &["now"]),
        (screens::scene_waiting, "2 pull requests merged", &["now"]),
        (screens::scene_running, "Updating pages: 2 of 4", &["stop"]),
        (
            screens::scene_over_limit,
            "12 pages need updating",
            &["go-on"],
        ),
        (screens::scene_blocked, "Updates can't run now", &["now"]),
        (
            screens::scene_rewritten,
            "The branch's history was rewritten",
            &["rebuild"],
        ),
        (
            screens::scene_paused,
            "Automatic updates are paused",
            &["now", "resume"],
        ),
        (
            screens::scene_stopped,
            "The last update stopped early",
            &["now"],
        ),
        (
            screens::scene_elsewhere,
            "Another window is updating the wiki",
            &[],
        ),
        (
            screens::scene_empty,
            "2 suggestions wait for you",
            &["review"],
        ),
        (screens::scene_nothing_waits, "The wiki is current", &[]),
        (screens::scene_tried, "1 page waiting for answers", &["now"]),
        (
            screens::scene_not_connected,
            "Not connected to GitHub",
            &["connect"],
        ),
        (screens::scene_checking, "Checking what merged", &["now"]),
        (
            screens::scene_rebuild_stopped,
            "The rebuild stopped halfway",
            &["now", "go-on"],
        ),
    ];
    let actions = ["now", "stop", "go-on", "rebuild", "resume", "connect"];
    for (scene, title, expected) in cases {
        let rt = at(scene);
        assert!(says(&rt, title), "{title}");
        let shown = actions
            .iter()
            .filter(|a| rt.find(&format!("autowiki/updates/{a}")).is_some());
        let expected = expected.iter().filter(|a| **a != "review");
        assert!(shown.eq(expected), "{title}");
    }
}

#[test]
fn a_rebuild_asks_first_and_says_what_it_costs() {
    let mut rt = at(screens::scene_rewritten);
    click(&mut rt, "autowiki/updates/rebuild");
    assert!(says(&rt, "Rebuild the wiki?") && says(&rt, "about 16 AI jobs"));
    press(&mut rt, Key::Escape);
    assert!(
        rt.state.autowiki_ui.confirm.is_none(),
        "Esc leaves the wiki as it is"
    );
}

#[test]
fn the_settings_say_that_edited_pages_always_ask() {
    let rt = at(screens::scene_list);
    assert!(says(&rt, "AutoWiki always asks first."));
    for key in [
        "autowiki/when-trigger",
        "autowiki/updates/managed-trigger",
        "autowiki/updates/pages",
        "autowiki/updates/day",
        "autowiki/updates/pause",
    ] {
        assert!(rt.find(key).is_some(), "{key}");
    }
}

#[test]
fn a_wiki_that_nothing_keeps_has_no_updates() {
    let rt = at(|s| s.route = Route::AutoWiki);
    assert!(rt.find("autowiki/updates/foot").is_none());
}

#[test]
fn history_names_the_pull_request() {
    let rt = at(screens::scene_history);
    assert!(says(&rt, "#1524") && says(&rt, "Raise the ledger timeout to 8 seconds"));
}

#[test]
fn a_search_finds_archived_pages_after_the_others() {
    let mut rt = at(screens::scene_archived);
    rt.update(|s, _| s.autowiki_ui.search = TextEdit::new("refund"));
    run(&mut rt, 0.2);
    assert_eq!(visible(&rt.state).last().map(|p| p.id), Some(RUNBOOK));
    assert!(rt.find(&format!("autowiki/page/{RUNBOOK}")).is_some());
}

#[test]
fn nothing_runs_over_with_forty_pages_and_long_words() {
    // Tall, so that everything is drawn.
    for size in [(1440.0, 6000.0), (960.0, 6000.0)] {
        let mut rt = App::new(crate::spec()).headless_runtime(size, Env::new(true, 1.0));
        rt.frame(0.0);
        rt.update(|s, _| screens::scene_many(s));
        run(&mut rt, 0.3);
        assert_eq!(rt.state.autowiki.pages.len(), 40);
        let inside = |rt: &Runtime<State>, inner: &str, outer: &str| {
            let (i, o) = (rect(rt, inner), rect(rt, outer));
            assert!(
                i[0] >= o[0] - 0.5 && i[0] + i[2] <= o[0] + o[2] + 0.5,
                "{inner} {i:?} leaves {outer} {o:?} at {size:?}"
            );
        };
        for i in 0..4 {
            inside(
                &rt,
                &format!("autowiki/page/{}", PageId(200 + i)),
                "autowiki/pages",
            );
        }
        inside(
            &rt,
            "autowiki/failed",
            &format!("autowiki/article/{}", PageId(200)),
        );
        inside(&rt, "autowiki/failed/update", "autowiki/failed");
        // Thirty-odd pull requests in a line.
        rt.update(|s, _| open_page(s, PageId(229)));
        run(&mut rt, 0.2);
        assert!(says(&rt, "and 25 more"));
        inside(&rt, "autowiki/behind/pr/1503", "autowiki/behind");
        click(&mut rt, "autowiki/updates/open");
        let rows = [200, 239].map(|id| format!("page/{}", PageId(id)));
        for key in rows.iter().map(String::as_str).chain(["prs", "open"]) {
            inside(
                &rt,
                &format!("autowiki/updates/4/{key}"),
                "autowiki/updates/past",
            );
        }
        let left = rect(&rt, "autowiki/updates")[0];
        let past = rt.elements();
        let past = past
            .iter()
            .filter(|e| !e.exiting && e.rect[0] >= left && e.text.is_some());
        for e in past {
            assert!(
                e.rect[0] + e.rect[2] <= size.0 + 0.5,
                "{:?} {:?}",
                e.text,
                e.rect
            );
        }
    }
}

#[test]
fn a_merged_pull_request_leads_to_its_update() {
    let mut rt = at(crate::views::pull_requests::scene_wiki_line);
    assert!(says(&rt, "Wiki: 1 page updated, 1 proposal"));
    click(&mut rt, "prs/wiki");
    assert_eq!(
        (rt.state.route.clone(), rt.state.autowiki_ui.mode),
        (Route::AutoWiki, Mode::Updates)
    );
    // Lane notice draws AutoWiki over the connected inbox; without one it shows as ever.
    rt.update(|s, _| s.github.live = None);
    run(&mut rt, 0.5);
    assert!(
        rt.find(&format!("autowiki/updates/4/page/{LEDGER}"))
            .is_some()
    );

    // One no update covered says nothing.
    let rt = at(|s| {
        crate::views::pull_requests::scene_wiki_line(s);
        s.autowiki.updates.past.clear();
    });
    assert!(rt.find("prs/header").is_some() && rt.find("prs/wiki").is_none());
}

#[test]
fn a_wiki_nothing_looked_at_isnt_called_current() {
    // Without the inbox of its repository.
    let mut rt = at(screens::scene_list);
    rt.update(|s, _| {
        s.autowiki_ui.sample_runner = None;
        s.autowiki.updates.waiting = None;
    });
    run(&mut rt, 0.3);
    assert!(!says(&rt, "Everything that merged is checked") && !says(&rt, "Current"));
    assert!(says(&rt, "Not connected to GitHub"));
    click(&mut rt, "autowiki/updates/connect");
    assert_eq!(rt.state.route, Route::PullRequests(PrFilter::All));
    let mut rt = at(screens::scene_current);
    rt.update(|s, _| s.autowiki_ui.sample_runner = None);
    run(&mut rt, 0.3);
    assert!(rt.find("autowiki/current").is_none());

    // With it, before the first look.
    let mut rt = at(screens::scene_list);
    rt.update(|s, _| s.autowiki.updates.waiting = None);
    run(&mut rt, 0.3);
    assert!(says(&rt, "Checking what merged") && !says(&rt, "Everything that merged is checked"));

    // Paused before it looked: that nothing merged isn't known.
    let mut rt = at(screens::scene_paused);
    rt.update(|s, _| s.autowiki.updates.waiting = None);
    run(&mut rt, 0.3);
    assert!(says(&rt, "Automatic updates are paused") && !says(&rt, "Nothing merged"));
}

#[test]
fn esc_leaves_the_updates_as_it_leaves_history() {
    let mut rt = at(screens::scene_list);
    press(&mut rt, Key::Escape);
    assert_eq!(rt.state.autowiki_ui.mode, Mode::Read);
}

#[test]
fn nothing_promises_an_update_that_waits_for_a_person() {
    let by_hand: fn(&mut State) = |s| s.autowiki.updates.settings.when = When::Manual;
    let paused: fn(&mut State) = |s| {
        let done = s.autowiki.updates.processed.as_mut();
        done.expect("a wiki that is kept").paused = true;
    };
    for hold in [by_hand, paused] {
        for (scene, promise) in [
            (screens::scene_stopped as fn(&mut State), "next merge"),
            (screens::scene_empty, "starts after a pull request merges"),
            (screens::scene_update_failed, "next update tries again"),
        ] {
            let mut rt = at(scene);
            assert!(says(&rt, promise), "{promise}: while updates are automatic");
            rt.update(|s, _| hold(s));
            run(&mut rt, 0.3);
            assert!(!says(&rt, promise), "{promise}");
        }
    }
}

#[test]
fn a_tried_question_fits_the_smallest_window() {
    let rt = sized(screens::scene_tried, (960.0, 600.0));
    assert!(says(&rt, "AutoWiki looked and changed nothing.") && !says(&rt, "is current"));
    let card = rect(&rt, "autowiki/updates/standing");
    for key in ["autowiki/updates/title", "autowiki/updates/now"] {
        let e = rect(&rt, key);
        assert!(
            e[0] >= card[0] && e[0] + e[2] <= card[0] + card[2] && e[1] + e[3] <= 600.0,
            "{key} {e:?} leaves {card:?}"
        );
    }
}

#[test]
fn a_paused_wiki_can_resume_with_merges_waiting() {
    let rt = sized(screens::scene_paused, (960.0, 600.0));
    assert!(rt.find("autowiki/updates/now").is_some());
    assert!(rt.find("autowiki/updates/resume").is_some());
}

#[test]
fn the_updates_say_that_suggestions_wait_and_lead_to_them() {
    let mut rt = at(screens::scene_list);
    assert!(says(&rt, "2 suggestions wait for you") && says(&rt, "2 to review"));
    click(&mut rt, "autowiki/updates/review");
    assert_eq!(current(&rt.state).map(|p| p.id), Some(GETTING_STARTED));
    assert!(rt.find("autowiki/proposal").is_some());
}

#[test]
fn an_updates_age_is_the_same_everywhere() {
    let rt = at(screens::scene_list);
    assert!(says(&rt, "12 min ago") && !says(&rt, "15 min ago"));
}

#[test]
fn one_button_tries_a_failed_update_again() {
    let rt = at(screens::scene_update_failed);
    let again = rt.elements();
    let again = again
        .iter()
        .filter(|e| e.text.as_deref() == Some("Try again"));
    assert_eq!(again.count(), 1);
}

#[test]
fn an_unfinished_rebuild_says_so_and_waits_for_a_person() {
    let rt = at(screens::scene_rebuild_stopped);
    assert!(says(&rt, "The rebuild stopped halfway") && !says(&rt, "Rebuilt the wiki"));
    assert!(says(
        &rt,
        "3 of 8 pages are done, and the rest takes about 10 AI jobs."
    ));
    assert!(rt.find("autowiki/updates/go-on").is_some());
    assert!(says(&rt, "Update now"), "the way back to ordinary updates");
}

#[test]
fn history_shows_long_lines_whole() {
    let rt = at(screens::scene_history);
    let long = rt.elements();
    let long = long.iter().filter(|e| !e.exiting && e.rect[0] > 500.0);
    let mut long = long.filter(|e| {
        e.text
            .as_deref()
            .is_some_and(|t| t.contains("8 seconds") && t.len() > 90)
    });
    assert!(
        long.any(|e| e.rect[3] > 30.0),
        "a paragraph takes more than one line"
    );
}

/// GitHub, with the one answer it gives.
struct Hub(Mutex<Result<Since, String>>);

impl Merges for Hub {
    fn merged_since(&self, _: &str, _: &str, _: &str) -> Result<Since, String> {
        self.0.lock().unwrap().clone()
    }
}

/// Slice with a wiki of one page, saved in `config` at commit c1, that follows `hub`.
fn followed(config: &std::path::Path, hub: &Arc<Hub>) -> Runtime<State> {
    let place = crate::local::Location::Local(config.join("checkout"));
    let store = Store::new(config, &place);
    let mut page = sample::kept(1_800_000_000).remove(0);
    page.id = new_id();
    page.proposal = None;
    page.baseline = Some("c1".into());
    store.create(&page).unwrap();
    store.bring_to("main", "c1").unwrap();
    let mut rt = app();
    let s = &mut rt.state;
    s.local.set_location(Some(place));
    s.review_ui.engine = Some(crate::views::review::job::Engine {
        tools: slice_core::harness::Tools::fixture(std::path::Path::new("no-tools")),
        harness: slice_core::harness::Harness::Claude,
        store: std::path::PathBuf::new(),
    });
    s.autowiki = crate::autowiki::Wiki::open(Some(store));
    s.autowiki.updates.read_from(hub.clone());
    s.route = Route::AutoWiki;
    rt
}

/// The inbox sees the default branch at `commit`, and Slice reads what merged.
fn seen_at(rt: &mut Runtime<State>, commit: &str, read: impl Fn(&State) -> bool) {
    let head = Head {
        branch: "main".into(),
        commit: commit.into(),
    };
    rt.update(|s, tx| refreshed(s, Some(head), tx));
    let start = std::time::Instant::now();
    run(rt, 0.3);
    while !read(&rt.state) {
        assert!(start.elapsed().as_secs() < 15, "nothing read {commit}");
        std::thread::sleep(std::time::Duration::from_millis(1));
        run(rt, 0.1);
    }
    run(rt, 0.3);
}

#[test]
fn a_page_isnt_called_current_while_the_newest_merges_cant_be_read() {
    let dir = tempfile::tempdir().unwrap();
    let hub = Arc::new(Hub(Mutex::new(Err("GitHub can't be reached.".into()))));
    let mut rt = followed(dir.path(), &hub);
    seen_at(&mut rt, "c1", |s| s.autowiki.updates.waiting.is_some());
    assert!(rt.find("autowiki/current").is_some());
    // Something merges, and GitHub can't say what.
    seen_at(&mut rt, "c2", |s| s.autowiki.updates.blocked.is_some());
    assert!(rt.find("autowiki/current").is_none());
}

#[test]
fn the_card_says_a_reason_once_and_only_one_its_button_minds() {
    let dir = tempfile::tempdir().unwrap();
    let hub = Arc::new(Hub(Mutex::new(Ok(Since::Rewritten))));
    let mut rt = followed(dir.path(), &hub);
    seen_at(&mut rt, "c2", |s| s.autowiki.updates.blocked.is_some());
    assert!(rt.state.autowiki.updates.blocked == Some(Block::Rewritten));
    rt.update(|s, _| screens::show(s));
    run(&mut rt, 0.3);
    assert!(rt.find("autowiki/updates/rebuild").is_some());
    assert!(!says(&rt, "Rebuild the wiki to go on"));
    // Half way through the rebuild, its button goes on.
    rt.update(|s, _| {
        let mut record = sample::over_limit(1_800_000_000);
        (record.rebuild, record.waits) = (true, None);
        s.autowiki.updates.past.insert(0, (1, record));
    });
    run(&mut rt, 0.3);
    assert!(says(&rt, "It goes on when you say so"));
    assert!(!says(&rt, "Rebuild the wiki to go on"));

    // What keeps updates from running is the card's own text already.
    let why = "Connect Claude or Codex in Settings first.";
    rt.update(|s, _| {
        s.review_ui.engine = None;
        s.autowiki.updates.past.clear();
        s.autowiki.updates.blocked = Some(Block::Trouble(why.into()));
    });
    run(&mut rt, 0.3);
    assert!(screens::cannot_start(&rt.state).as_deref() == Some(why));
    let said = rt.elements();
    let said = said.iter().filter_map(|e| e.text.as_deref());
    assert_eq!(said.filter(|t| t.contains(why)).count(), 1);
}
