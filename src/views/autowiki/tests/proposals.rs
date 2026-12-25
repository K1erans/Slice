//! What AutoWiki suggests, settled from the page: accepted, edited, rejected, archived and restored, and refused when it
//! isn't what was on screen any more.

use slice_core::wiki::{Change, Edits, Offered, Owner, Proposal};

use super::saved::{editor, files, window};
use super::setup_screens::{at, click, rect, says, sized};
use super::*;
use crate::mock_autowiki::updates::{self as sample, GETTING_STARTED, LEDGER, RUNBOOK};
use crate::views::autowiki::updates as screens;
use slice_core::fixture::Repo;

fn get(rt: &Runtime<State>, id: PageId) -> &Page {
    rt.state.autowiki.page(id).expect("the page is there")
}

fn toast(rt: &Runtime<State>) -> &str {
    rt.state.toasts.last().map_or("", |t| &t.message)
}

#[test]
fn a_change_is_accepted_in_one_click() {
    let mut rt = at(screens::scene_proposal);
    assert!(says(&rt, "AutoWiki suggests a change") && says(&rt, "#1524"));
    click(&mut rt, "autowiki/proposal/accept");
    let p = get(&rt, GETTING_STARTED);
    assert!(p.body().contains("| `LEDGER_TIMEOUT_MS` | `8000` |"));
    assert!(p.body().contains("seed the stub"), "sam's note stays");
    assert_eq!((p.current().author.as_str(), p.revisions.len()), ("kk", 3));
    assert!(matches!(&p.current().origin, Origin::Accepted(w) if w.prs == [1524]));
    assert!(p.proposal.is_none() && rt.find("autowiki/proposal").is_none());
    assert!(says(&rt, "Current"));
}

#[test]
fn a_folded_change_cant_be_accepted_unseen() {
    let mut rt = at(screens::scene_proposal);
    click(&mut rt, "autowiki/proposal/fold");
    assert!(rt.find("autowiki/proposal/accept").is_none());
    click(&mut rt, "autowiki/proposal/fold");
    assert!(rt.find("autowiki/proposal/accept").is_some());
}

#[test]
fn an_edited_proposal_saves_as_the_persons_text() {
    let mut rt = at(screens::scene_proposal);
    click(&mut rt, "autowiki/proposal/edit");
    let opened = editor(&rt).expect("the editor is open");
    assert!(opened.body.text.contains("`8000`"), "with the change made");
    type_text(&mut rt, "Mine. ");
    click(&mut rt, "autowiki/editor/save");
    let p = get(&rt, GETTING_STARTED);
    assert!(p.body().contains("`Mine. 8000`"), "typed at the change");
    assert_eq!(
        (p.current().origin.clone(), p.owner()),
        (Origin::Person, Owner::You)
    );
    assert!(p.proposal.is_none(), "saving settled it");
    assert_eq!(
        p.current().summary,
        "The default ledger timeout is 8 seconds now, not 5."
    );
}

#[test]
fn a_proposal_can_be_saved_as_it_opened_or_left_waiting() {
    let mut rt = at(screens::scene_proposal);
    click(&mut rt, "autowiki/proposal/edit");
    click(&mut rt, "autowiki/editor/cancel");
    assert!(
        editor(&rt).is_none(),
        "nothing was typed, so nothing is asked"
    );
    assert!(get(&rt, GETTING_STARTED).proposal.is_some());
    click(&mut rt, "autowiki/proposal/edit");
    click(&mut rt, "autowiki/editor/save");
    assert!(get(&rt, GETTING_STARTED).proposal.is_none());
    assert_eq!(get(&rt, GETTING_STARTED).revisions.len(), 3);
}

#[test]
fn rejecting_keeps_the_text_and_the_reason_when_one_is_given() {
    for (typed, kept) in [("", None), ("   ", None), ("  Not  yet ", Some("Not yet"))] {
        let mut rt = at(screens::scene_proposal);
        click(&mut rt, "autowiki/proposal/reject");
        assert!(
            rt.find("autowiki/proposal/accept").is_none(),
            "the reason takes the buttons' place"
        );
        if !typed.is_empty() {
            type_text(&mut rt, typed);
        }
        click(&mut rt, "autowiki/proposal/why/reject");
        let p = get(&rt, GETTING_STARTED);
        assert!(p.proposal.is_none() && p.body().contains("`5000`"));
        assert_eq!(p.revisions.len(), 2);
        assert_eq!(p.rejected.len(), 1);
        assert_eq!(
            (p.rejected[0].why.as_deref(), p.rejected[0].by.as_str()),
            (kept, "kk")
        );
    }
}

#[test]
fn rejecting_can_be_called_off() {
    let mut rt = at(screens::scene_proposal);
    click(&mut rt, "autowiki/proposal/reject");
    press(&mut rt, Key::Escape);
    assert!(
        rt.find("autowiki/proposal/accept").is_some(),
        "Esc brings the buttons back"
    );
    click(&mut rt, "autowiki/proposal/reject");
    click(&mut rt, "autowiki/proposal/why/cancel");
    assert!(get(&rt, GETTING_STARTED).proposal.is_some());
}

#[test]
fn a_page_is_archived_and_restored_from_the_screen() {
    let mut rt = at(screens::scene_proposal_archive);
    assert!(says(&rt, "AutoWiki suggests archiving this page") && says(&rt, "history stay"));
    assert!(
        rt.find("autowiki/proposal/edit").is_none(),
        "there is no text to edit"
    );
    click(&mut rt, "autowiki/proposal/accept");
    assert!(get(&rt, RUNBOOK).archived.is_some());
    assert!(ordered(&rt.state).iter().all(|p| p.id != RUNBOOK));
    assert!(says(&rt, "Archived by kk"), "it is still on screen");
    assert!(
        rt.find("autowiki/edit").is_none(),
        "nobody edits an archived page"
    );
    press(&mut rt, Key::Text("e".into()));
    assert!(editor(&rt).is_none(), "not with E either");

    // Its group folds, and opens again.
    let row = format!("autowiki/page/{RUNBOOK}");
    assert!(rt.find(&row).is_some());
    click(&mut rt, "autowiki/archived-group");
    assert!(rt.find(&row).is_none());
    click(&mut rt, "autowiki/archived-group");
    click(&mut rt, &row);
    click(&mut rt, "autowiki/unarchive");
    let p = get(&rt, RUNBOOK);
    assert!(p.archived.is_none() && p.revisions.len() == 1);
    assert!(
        rt.find("autowiki/archived-group").is_none(),
        "the empty group goes"
    );
}

#[test]
fn a_page_is_handed_back_to_autowiki() {
    let mut rt = at(screens::scene_proposal);
    assert_eq!(get(&rt, GETTING_STARTED).owner(), Owner::You);
    click(&mut rt, "autowiki/hand-back");
    assert_eq!(get(&rt, GETTING_STARTED).owner(), Owner::AutoWiki);
    assert!(rt.find("autowiki/hand-back").is_none() && says(&rt, "Managed by AutoWiki"));
}

#[test]
fn each_change_names_its_own_pull_request() {
    let rt = at(screens::scene_proposal_several);
    for key in ["autowiki/proposal/change/0", "autowiki/proposal/change/1"] {
        assert!(rt.find(key).is_some(), "{key}");
    }
    assert!(says(&rt, "Retry ledger calls that time out"));
    assert!(says(&rt, "Raise the ledger timeout to 8 seconds"));
}

#[test]
fn a_stale_proposal_isnt_shown() {
    let mut rt = at(screens::scene_proposal);
    rt.update(|s, _| {
        let p = s
            .autowiki
            .pages
            .iter_mut()
            .find(|p| p.id == GETTING_STARTED)
            .unwrap();
        let r = p.revisions.last_mut().unwrap();
        r.body = r.body.replace("`5000`", "`6000`");
    });
    run(&mut rt, 0.1);
    assert!(get(&rt, GETTING_STARTED).stale());
    assert!(rt.find("autowiki/proposal").is_none());
    let mark = freshness::mark(&rt.state, get(&rt, GETTING_STARTED));
    assert_eq!(mark, None);
}

#[test]
fn a_page_to_add_reads_like_a_page() {
    let mut rt = at(screens::scene_proposed_page);
    assert!(says(&rt, "AutoWiki suggests a new page") && says(&rt, "Payments-Signature"));
    assert!(rt.find("autowiki/proposal/accept").is_some());
    assert!(rt.find("autowiki/edit").is_none());
    press(&mut rt, Key::Text("e".into()));
    press(&mut rt, Key::Text("h".into()));
    assert!(
        editor(&rt).is_none() && rt.state.autowiki_ui.mode == Mode::Read,
        "E and H have no page"
    );
    click(&mut rt, "autowiki/proposal/reject");
    assert!(rt.find("autowiki/proposal/why/reject").is_some());
    click(&mut rt, &format!("autowiki/page/{LEDGER}"));
    assert_eq!(current(&rt.state).map(|p| p.id), Some(LEDGER));

    // One that was turned down is gone from the list.
    rt.update(|s, _| {
        s.autowiki.updates.offers[0].declined = Some(slice_core::wiki::Declined {
            why: None,
            by: "kk".into(),
            at: 1,
        });
    });
    run(&mut rt, 0.1);
    assert!(
        rt.find(&format!("autowiki/page/{}", sample::OFFER))
            .is_none()
    );
}

// ---------------------------------------------------------------------------
// Two windows on one wiki

fn suggestion(p: &Page, new: &str) -> Proposal {
    let edits = Edits {
        changes: vec![Change {
            old: "5 seconds".into(),
            new: new.into(),
            pr: Some(1524),
            sources: Vec::new(),
        }],
        ..Edits::default()
    };
    sample::proposal(p, Offered::Edit(edits), "It changed.", &[1524], 1)
}

/// Has page `title` of `rt`'s wiki on disk offer `new`.
fn propose(rt: &mut Runtime<State>, title: &str, new: &str) {
    let p = page(&rt.state, title);
    let (id, base, offer) = (p.id, p.current().id, suggestion(p, new));
    let change = move |p: &mut Page| {
        p.propose(offer);
        true
    };
    rt.update(|s, tx| saving::settle(s, id, base, "Offered".into(), change, tx));
    run(rt, 0.3);
}

/// A wiki on disk whose Home offers "8 seconds", open in two windows.
fn two_windows(repo: &Repo, config: &std::path::Path) -> (Runtime<State>, Runtime<State>) {
    let mut one = window(repo, config);
    super::saved::create(&mut one, "Home", "It waits 5 seconds.");
    propose(&mut one, "Home", "8 seconds");
    let two = window(repo, config);
    assert!(two.find("autowiki/proposal/accept").is_some());
    (one, two)
}

fn home_on_disk(repo: &Repo, config: &std::path::Path) -> Page {
    page(&window(repo, config).state, "Home").clone()
}

#[test]
fn accepting_lasts() {
    let (repo, config) = (Repo::new(), tempfile::tempdir().unwrap());
    let (_one, mut two) = two_windows(&repo, config.path());
    click(&mut two, "autowiki/proposal/accept");
    let home = home_on_disk(&repo, config.path());
    assert_eq!(
        (home.body().trim_end(), &home.proposal),
        ("It waits 8 seconds.", &None)
    );
}

#[test]
fn a_proposal_that_changed_while_open_is_refused() {
    let buttons: [&[&str]; 3] = [
        &["autowiki/proposal/accept"],
        &["autowiki/proposal/reject", "autowiki/proposal/why/reject"],
        &["autowiki/proposal/edit"],
    ];
    for keys in buttons {
        let (repo, config) = (Repo::new(), tempfile::tempdir().unwrap());
        let (mut one, mut two) = two_windows(&repo, config.path());
        propose(&mut one, "Home", "9 seconds");
        // `two` still draws the first one: the presses land before it looks at the disk again.
        two.update(|s, _| {
            let p = s
                .autowiki
                .pages
                .iter_mut()
                .find(|p| p.title() == "Home")
                .unwrap();
            p.proposal = Some(suggestion(p, "8 seconds"));
        });
        frames(&mut two, 0.02);
        for key in keys {
            two.click(key);
            frames(&mut two, 0.02);
        }
        run(&mut two, 0.3);
        assert_eq!(toast(&two), saving::MOVED_ON, "{keys:?}");
        assert!(editor(&two).is_none());
        let home = home_on_disk(&repo, config.path());
        assert_eq!(
            (home.body().trim_end(), home.revisions.len()),
            ("It waits 5 seconds.", 1)
        );
        assert!(home.rejected.is_empty());
        assert_eq!(
            home.proposed_body().as_deref().map(str::trim_end),
            Some("It waits 9 seconds.")
        );
    }
}

#[test]
fn a_proposal_whose_page_was_edited_meanwhile_is_refused() {
    let (repo, config) = (Repo::new(), tempfile::tempdir().unwrap());
    let (mut one, mut two) = two_windows(&repo, config.path());
    let (id, base) = (
        page(&one.state, "Home").id,
        page(&one.state, "Home").current().id,
    );
    let change = |p: &mut Page| {
        let text = Text {
            title: "Home".into(),
            body: "It waits forever.".into(),
            summary: String::new(),
        };
        let sam = Signed {
            name: "sam".into(),
            initials: "SM".into(),
            at: 2,
        };
        p.edit(text, sam);
        true
    };
    one.update(|s, tx| saving::settle(s, id, base, "Saved".into(), change, tx));
    run(&mut one, 0.3);
    two.click("autowiki/proposal/accept");
    run(&mut two, 0.3);
    assert_eq!(toast(&two), saving::MOVED_ON);
    assert_eq!(
        home_on_disk(&repo, config.path()).body().trim_end(),
        "It waits forever."
    );
}

#[test]
fn an_edit_of_a_proposal_that_changed_stays_open_and_unsaved() {
    let (repo, config) = (Repo::new(), tempfile::tempdir().unwrap());
    let (mut one, mut two) = two_windows(&repo, config.path());
    click(&mut two, "autowiki/proposal/edit");
    type_text(&mut two, "Mine. ");
    propose(&mut one, "Home", "9 seconds");
    two.click("autowiki/editor/save");
    run(&mut two, 0.3);
    assert!(
        editor(&two).is_some_and(|e| e.body.text.contains("Mine. ")),
        "the text isn't lost"
    );
    let home = home_on_disk(&repo, config.path());
    assert_eq!(
        (home.body().trim_end(), home.revisions.len()),
        ("It waits 5 seconds.", 1)
    );
    assert!(says(&two, "has changed since you started this edit"));
    assert!(!files(config.path(), "").is_empty());
}

#[test]
fn a_half_edited_proposal_is_still_settled_after_a_restart() {
    let (repo, config) = (Repo::new(), tempfile::tempdir().unwrap());
    let (one, mut two) = two_windows(&repo, config.path());
    click(&mut two, "autowiki/proposal/edit");
    type_text(&mut two, "Mine. ");
    run(&mut two, 2.0);
    drop((one, two));
    let mut again = window(&repo, config.path());
    click(&mut again, "autowiki/editor/save");
    run(&mut again, 0.3);
    let home = home_on_disk(&repo, config.path());
    assert!(home.body().contains("Mine. ") && home.body().contains("8 seconds"));
    assert_eq!(home.proposal, None, "not left waiting beside its own text");
}

#[test]
fn a_refused_save_keeps_the_draft_so_a_restart_finds_the_text() {
    let (repo, config) = (Repo::new(), tempfile::tempdir().unwrap());
    let (mut one, mut two) = two_windows(&repo, config.path());
    click(&mut two, "autowiki/proposal/edit");
    type_text(&mut two, "Mine. ");
    run(&mut two, 2.0);
    propose(&mut one, "Home", "9 seconds");
    ctrl_s(&mut two);
    run(&mut two, 3.0);
    assert!(super::saved::draft_files(config.path()) > 0);
    // Slice quits.
    two.update(|s, _| drafts::flush(s));
    drop((one, two));
    let again = window(&repo, config.path());
    assert!(editor(&again).is_some_and(|e| e.body.text.contains("Mine. ")));
}

#[test]
fn esc_calls_off_a_rejection_from_its_buttons_too() {
    let mut rt = at(screens::scene_proposal);
    click(&mut rt, "autowiki/proposal/reject");
    press(&mut rt, Key::Tab);
    press(&mut rt, Key::Escape);
    assert!(rt.find("autowiki/proposal/accept").is_some());
}

#[test]
fn a_rejected_new_page_stays_on_screen_and_says_so() {
    let (repo, config) = (Repo::new(), tempfile::tempdir().unwrap());
    let mut rt = window(&repo, config.path());
    super::saved::create(&mut rt, "Home", "Hi.");
    let offer = sample::offer(1_800_000_000);
    let store = rt.state.autowiki.store().unwrap();
    store.offer_page(&offer, None).unwrap();
    rt.update(|s, _| {
        s.autowiki.reload();
        open_page(s, sample::OFFER);
    });
    run(&mut rt, 0.3);
    click(&mut rt, "autowiki/proposal/reject");
    type_text(&mut rt, "Refunds covers it");
    click(&mut rt, "autowiki/proposal/why/reject");
    run(&mut rt, 1.0);
    assert_eq!(offers(&rt.state).count(), 0);
    assert!(says(&rt, "Payments-Signature"), "its text is still there");
    assert!(says(&rt, "Rejected by") && says(&rt, "Refunds covers it"));
    assert!(rt.find("autowiki/proposal/accept").is_none());
    press(&mut rt, Key::Text("e".into()));
    assert!(editor(&rt).is_none(), "E has no page");
}

#[test]
fn edit_never_drops_the_suggestion() {
    let mut rt = at(screens::scene_proposal);
    assert!(rt.find("autowiki/edit").is_none(), "one button edits");
    press(&mut rt, Key::Text("e".into()));
    let e = editor(&rt).expect("the editor is open");
    assert!(e.proposal.is_some() && e.body.text.contains("`8000`"));
}

#[test]
fn the_editor_opens_where_the_suggestion_changes_the_text() {
    let mut rt = sized(screens::scene_proposal, (960.0, 600.0));
    click(&mut rt, "autowiki/proposal/edit");
    let e = editor(&rt).expect("the editor is open");
    assert!(e.body.text[e.body.focus..].starts_with("8000"));
    let moved = rect(&rt, "autowiki/editor/body")[1];
    assert!(moved < 0.0, "scrolled to it: {moved}");
}

#[test]
fn a_change_can_be_accepted_without_scrolling() {
    for size in [(960.0, 600.0), (1440.0, 900.0)] {
        for scene in [screens::scene_proposal, screens::scene_proposal_several] {
            let rt = sized(scene, size);
            let accept = rect(&rt, "autowiki/proposal/accept");
            assert!(accept[1] + accept[3] <= size.1, "{accept:?} at {size:?}");
        }
    }
}

#[test]
fn the_line_under_an_archived_title_stays_one_line() {
    let rt = sized(screens::scene_archived, (960.0, 600.0));
    let line = rect(&rt, "autowiki/provenance");
    let from = rect(&rt, "autowiki/baseline");
    assert!(from[1] < line[1] + line[3], "{from:?} is in {line:?}");
}

#[test]
fn an_edit_left_unfinished_comes_back_under_a_suggestion() {
    let (repo, config) = (Repo::new(), tempfile::tempdir().unwrap());
    let mut rt = window(&repo, config.path());
    super::saved::create(&mut rt, "Home", "It waits 5 seconds.");
    press(&mut rt, Key::Text("e".into()));
    run(&mut rt, 0.3);
    type_text(&mut rt, "Half a thought. ");
    run(&mut rt, 2.0);
    rt.update(|s, tx| start_new(s, None, tx));
    run(&mut rt, 0.5);
    click(&mut rt, "autowiki/editor/cancel");
    propose(&mut rt, "Home", "8 seconds");
    click(&mut rt, "autowiki/proposal/edit");
    run(&mut rt, 0.3);
    let left = editor(&rt).expect("the editor is open");
    assert!(left.body.text.contains("Half a thought."));
    assert!(toast(&rt).starts_with("This is the edit you left unfinished"));
}
