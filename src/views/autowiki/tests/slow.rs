//! The disk is slow or another window is saving: the interface goes on, and nothing typed meanwhile is lost.

use std::fs::File;
use std::path::Path;
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use super::saved::{create, draft_files, editor, files, says, type_into_page, window};
use super::*;
use slice_core::fixture::Repo;

/// Another window holds the wiki's lock until this is dropped.
fn other_window_saves(config: &Path) -> File {
    let lock = File::options().write(true).open(&files(config, "/lock")[0]).unwrap();
    lock.lock().unwrap();
    lock
}

/// Frames only: what is on its way to disk stays there.
fn save_keys(rt: &mut Runtime<State>) {
    rt.key(KeyEvent { key: Key::Command('s'), mods: Mods { cmd: true, ctrl: true, ..Mods::default() } });
    frames(rt, 0.05);
}

fn type_on(rt: &mut Runtime<State>, words: &str) {
    rt.key(KeyEvent { key: Key::Text(words.into()), mods: Mods::default() });
    frames(rt, 0.05);
}

/// The disk goes on in a moment, while the test waits for it.
fn soon(slow: Sender<()>) {
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(80));
        drop(slow);
    });
}

fn body(rt: &Runtime<State>) -> &str {
    &editor(rt).expect("an open editor").body.text
}

fn toasted(rt: &Runtime<State>, words: &str) -> bool {
    rt.state.toasts.iter().any(|t| t.message.contains(words))
}

#[test]
fn a_lock_another_window_holds_never_stalls_a_frame() {
    let (repo, config) = (Repo::new(), tempfile::tempdir().unwrap());
    let mut rt = window(&repo, config.path());
    create(&mut rt, "Home", "Hi. ");
    type_into_page(&mut rt, "More.");
    let lock = other_window_saves(config.path());
    // Held for the whole of this: a window that waited for it would only draw again once the save was refused.
    let start = Instant::now();
    save_keys(&mut rt);
    assert!(!says(&rt, "Saving…"), "not for a save that may land any moment");
    let ready = |rt: &Runtime<State>| rt.elements().iter().any(|e| e.text.as_deref() == Some("Save page"));
    assert!(ready(&rt));
    frames(&mut rt, 0.4);
    assert!(says(&rt, "Saving…"));
    assert!(rt.state.autowiki.busy() && !toasted(&rt, "busy saving"));
    assert_eq!(page(&rt.state, "Home").revisions.len(), 1, "nothing shows before it is on disk");
    // Neither leaves the edit while it is being saved.
    press_only(&mut rt, Key::Escape);
    save_keys(&mut rt);
    assert_eq!((body(&rt), &rt.state.autowiki_ui.confirm), ("Hi. \nMore.", &None));

    std::thread::sleep(Duration::from_secs(1).saturating_sub(start.elapsed()));
    drop(lock);
    run(&mut rt, 0.1);
    assert!(editor(&rt).is_none());
    let home = page(&rt.state, "Home");
    assert_eq!((home.body(), home.revisions.len()), ("Hi. \nMore.\n", 2));
    assert_eq!(draft_files(config.path()), 0);
}

fn press_only(rt: &mut Runtime<State>, key: Key) {
    rt.key(KeyEvent { key, mods: Mods::default() });
    frames(rt, 0.05);
}

#[test]
fn what_is_typed_during_a_save_becomes_an_edit_of_the_saved_page() {
    let (repo, config) = (Repo::new(), tempfile::tempdir().unwrap());
    let mut rt = window(&repo, config.path());
    // Once for a page that is there, once for a new one.
    create(&mut rt, "Home", "Hi. ");
    for new in [false, true] {
        let (title, start) = if new { ("Deploy", "") } else { ("Home", "Hi. \n") };
        if new {
            rt.update(|s, tx| start_new(s, Some("Deploy"), tx));
            run(&mut rt, 0.1);
            type_text(&mut rt, "Saved.");
        } else {
            type_into_page(&mut rt, "Saved.");
        }
        let slow = rt.state.autowiki.stall();
        save_keys(&mut rt);
        type_on(&mut rt, " Later.");
        drop(slow);
        run(&mut rt, 0.1);
        assert_eq!(page(&rt.state, title).body(), format!("{start}Saved.\n"));
        assert_eq!(body(&rt), format!("{start}Saved. Later."));
        assert!(toasted(&rt, "What you typed since isn't saved yet"));
        assert!(overtaken(&rt.state.autowiki, editor(&rt).unwrap()).is_none());
        run(&mut rt, 1.2);
        assert_eq!(draft_files(config.path()), 2, "it has a draft, and the lock beside it");
        ctrl_s(&mut rt);
        assert!(editor(&rt).is_none());
        assert_eq!(page(&rt.state, title).body(), format!("{start}Saved. Later.\n"));
        assert_eq!(draft_files(config.path()), 0);
    }
}

#[test]
fn quitting_right_after_save_waits_for_it() {
    for more in ["", " Later."] {
        let (repo, config) = (Repo::new(), tempfile::tempdir().unwrap());
        let mut rt = window(&repo, config.path());
        create(&mut rt, "Home", "Hi. ");
        type_into_page(&mut rt, "Saved.");
        let slow = rt.state.autowiki.stall();
        save_keys(&mut rt);
        if !more.is_empty() {
            type_on(&mut rt, more);
        }
        soon(slow);
        drafts::flush(&mut rt.state);
        assert!(!rt.state.autowiki.busy());
        // The system ends Slice here: nothing is cleaned up. The files already hold everything.
        assert_eq!(draft_files(config.path()), if more.is_empty() { 0 } else { 2 });
        drop(rt);
        let rt = window(&repo, config.path());
        assert_eq!(page(&rt.state, "Home").body(), "Hi. \nSaved.\n");
        match editor(&rt) {
            None => assert!(more.is_empty()),
            Some(e) => {
                assert_eq!(e.body.text, format!("Hi. \nSaved.{more}"));
                assert!(overtaken(&rt.state.autowiki, e).is_none(), "it goes on from the saved page");
            }
        }
        assert_eq!(editor(&rt).is_some(), !more.is_empty());
    }
}

#[test]
fn a_save_refused_after_more_was_typed_keeps_all_of_it() {
    let (repo, config) = (Repo::new(), tempfile::tempdir().unwrap());
    let mut one = window(&repo, config.path());
    create(&mut one, "Home", "Hi. ");
    let mut two = window(&repo, config.path());
    type_into_page(&mut two, "From two.");
    type_into_page(&mut one, "From one.");
    ctrl_s(&mut one);
    let slow = two.state.autowiki.stall();
    save_keys(&mut two);
    type_on(&mut two, " And more.");
    drop(slow);
    run(&mut two, 0.1);
    assert_eq!(body(&two), "Hi. \nFrom two. And more.");
    assert!(says(&two, "has changed since you started this edit"));
    assert_eq!(page(&two.state, "Home").body(), "Hi. \nFrom one.\n");
    run(&mut two, 1.2);
    drop(two);
    assert_eq!(body(&window(&repo, config.path())), "Hi. \nFrom two. And more.");
}

#[test]
fn a_lock_held_too_long_refuses_and_the_next_save_works() {
    let (repo, config) = (Repo::new(), tempfile::tempdir().unwrap());
    let mut rt = window(&repo, config.path());
    create(&mut rt, "Home", "Hi. ");
    type_into_page(&mut rt, "More.");
    let lock = other_window_saves(config.path());
    ctrl_s(&mut rt);
    assert_eq!(body(&rt), "Hi. \nMore.");
    assert!(says(&rt, "another Slice window is busy saving"));
    drop(lock);
    ctrl_s(&mut rt);
    assert!(editor(&rt).is_none());
    assert_eq!(page(&rt.state, "Home").body(), "Hi. \nMore.\n");
}

#[test]
fn of_two_windows_saving_at_once_one_wins_and_both_texts_are_kept() {
    let (repo, config) = (Repo::new(), tempfile::tempdir().unwrap());
    let mut one = window(&repo, config.path());
    create(&mut one, "Home", "Hi. ");
    let mut two = window(&repo, config.path());
    type_into_page(&mut one, "One.");
    type_into_page(&mut two, "Two.");
    let lock = other_window_saves(config.path());
    save_keys(&mut one);
    save_keys(&mut two);
    drop(lock);
    run(&mut one, 0.1);
    run(&mut two, 0.1);
    let (won, lost, texts) = if editor(&one).is_none() { (&one, &two, ["One.", "Two."]) } else { (&two, &one, ["Two.", "One."]) };
    assert!(editor(won).is_none());
    assert_eq!(page(&won.state, "Home").body(), format!("Hi. \n{}\n", texts[0]));
    assert_eq!(page(&lost.state, "Home").body(), format!("Hi. \n{}\n", texts[0]));
    assert_eq!(body(lost), format!("Hi. \n{}", texts[1]));
}

#[test]
fn a_draft_on_its_way_never_outlives_its_page_or_its_edit() {
    for save in [true, false] {
        let (repo, config) = (Repo::new(), tempfile::tempdir().unwrap());
        let mut rt = window(&repo, config.path());
        create(&mut rt, "Home", "Hi. ");
        type_into_page(&mut rt, "More.");
        let slow = rt.state.autowiki.stall();
        frames(&mut rt, 1.1);
        if save {
            save_keys(&mut rt);
            frames(&mut rt, 1.2);
        } else {
            rt.update(|s, _| discard(s));
        }
        drop(slow);
        run(&mut rt, 1.2);
        assert!(editor(&rt).is_none());
        assert_eq!(draft_files(config.path()), 0);
        drop(rt);
        assert!(editor(&window(&repo, config.path())).is_none());
    }
}

#[test]
fn a_new_page_waits_for_the_open_edits_draft() {
    let (repo, config) = (Repo::new(), tempfile::tempdir().unwrap());
    let mut rt = window(&repo, config.path());
    create(&mut rt, "Home", "Hi. ");
    type_into_page(&mut rt, "Precious");
    let slow = rt.state.autowiki.stall();
    rt.update(|s, tx| start_new(s, None, tx));
    type_on(&mut rt, " words");
    assert_eq!(body(&rt), "Hi. \nPrecious words", "still the old one");
    drop(slow);
    run(&mut rt, 0.1);
    assert_eq!(editor(&rt).unwrap().page, None);
    rt.click("autowiki/editor/cancel");
    run(&mut rt, 0.1);
    rt.click("autowiki/edit");
    run(&mut rt, 0.1);
    assert_eq!(body(&rt), "Hi. \nPrecious words");
}

#[test]
fn restore_and_delete_wait_off_the_screen_too() {
    let (repo, config) = (Repo::new(), tempfile::tempdir().unwrap());
    let mut rt = window(&repo, config.path());
    create(&mut rt, "Home", "Hi. ");
    type_into_page(&mut rt, "More.");
    ctrl_s(&mut rt);
    let home = page_id(&rt.state, "Home");
    let lock = other_window_saves(config.path());
    rt.update(|s, tx| {
        show_history(s);
        restore(s, home, 1, tx);
        // Both wait for the restore.
        s.autowiki_ui.confirm = Some(Confirm::Delete(home));
        delete(s, tx);
        start_edit(s, tx);
    });
    frames(&mut rt, 0.4);
    assert!(toasted(&rt, "Restoring…") && toasted(&rt, "still saving the last change"));
    assert!(editor(&rt).is_none());
    assert_eq!(rt.state.autowiki_ui.confirm, Some(Confirm::Delete(home)), "still asked");
    drop(lock);
    run(&mut rt, 0.1);
    assert_eq!(page(&rt.state, "Home").revisions.len(), 3);
    assert_eq!(rt.state.autowiki_ui.revision, Some(3));
    assert_eq!(body(&rt), "Hi. \n", "the edit opens on the restored text");

    rt.update(|s, _| discard(s));
    run(&mut rt, 0.1);
    let slow = rt.state.autowiki.stall();
    rt.update(|s, tx| {
        s.autowiki_ui.confirm = Some(Confirm::Delete(home));
        delete(s, tx);
    });
    frames(&mut rt, 0.05);
    assert!(rt.state.autowiki.page(home).is_some());
    drop(slow);
    run(&mut rt, 0.1);
    assert!(rt.state.autowiki.pages.is_empty() && toasted(&rt, "Deleted Home"));
}

#[test]
fn switching_repository_during_a_save_waits_for_it_and_still_says_so() {
    let (one, two, config) = (Repo::new(), Repo::new(), tempfile::tempdir().unwrap());
    let mut rt = window(&one, config.path());
    create(&mut rt, "Home", "Hi. ");
    let first = rt.state.active_repo;
    let root = two.root.clone();
    rt.update(|s, tx| crate::local::open(s, crate::local::Open::Existing(root), tx));
    crate::local::tests::settle(&mut rt);
    rt.update(|s, tx| crate::local::select(s, first, tx));
    crate::local::tests::settle(&mut rt);
    rt.update(|s, _| s.navigate(Route::AutoWiki));
    run(&mut rt, 0.1);
    type_into_page(&mut rt, "Saved.");
    let slow = rt.state.autowiki.stall();
    save_keys(&mut rt);
    type_on(&mut rt, " Later.");
    soon(slow);
    let root = two.root.clone();
    rt.update(|s, tx| crate::local::open(s, crate::local::Open::Existing(root), tx));
    crate::local::tests::settle(&mut rt);
    assert!(toasted(&rt, "Saved Home"));
    rt.update(|s, tx| crate::local::select(s, first, tx));
    crate::local::tests::settle(&mut rt);
    assert_eq!(page(&rt.state, "Home").body(), "Hi. \nSaved.\n");
    assert_eq!(body(&rt), "Hi. \nSaved. Later.");
}

#[test]
fn pages_saved_by_autowiki_show_up_and_leave_the_edit_alone() {
    let (repo, config) = (Repo::new(), tempfile::tempdir().unwrap());
    let mut rt = window(&repo, config.path());
    create(&mut rt, "Home", "Hi. ");
    type_into_page(&mut rt, "Mine");
    let store = rt.state.autowiki.store().unwrap().clone();
    for n in 0..20 {
        let text = Text { title: format!("Page {n}"), body: "Written.\n".into(), summary: String::new() };
        let by = Signed { name: "AutoWiki".into(), initials: "AW".into(), at: 1 };
        store.create(&Page::new(crate::autowiki::new_id(), "Engineering", n, text, by, Origin::Person)).unwrap();
        rt.update(|s, _| s.autowiki.refresh());
        type_on(&mut rt, "!");
    }
    run(&mut rt, 0.1);
    assert_eq!(rt.state.autowiki.pages.len(), 21);
    assert_eq!(body(&rt), format!("Hi. \nMine{}", "!".repeat(20)));
    ctrl_s(&mut rt);
    assert!(editor(&rt).is_none());
}
