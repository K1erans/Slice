//! The wiki of a real checkout in the real app: closed and opened again on one config folder, in two windows at
//! once, and on a disk that refuses.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use super::*;
use crate::local::tests::{open_local_after, settle};
use slice_core::fixture::Repo;
use slice_core::wiki::Owner;

/// A window of Slice with `repo` open on its wiki.
pub(super) fn window(repo: &Repo, config: &Path) -> Runtime<State> {
    let config = config.to_owned();
    let mut rt = open_local_after(repo, |s| s.local.config = Some(config));
    rt.update(|s, _| s.navigate(Route::AutoWiki));
    settle(&mut rt);
    rt
}

/// Makes a page through the screen.
pub(super) fn create(rt: &mut Runtime<State>, title: &str, body: &str) {
    rt.click("autowiki/new");
    run(rt, 0.1);
    type_text(rt, title);
    rt.click("autowiki/editor/body");
    run(rt, 0.1);
    type_text(rt, body);
    rt.click("autowiki/editor/save");
    run(rt, 0.2);
    assert!(
        editor(rt).is_none(),
        "{title} saved: {:?}",
        rt.state.toasts.last().map(|t| &t.message)
    );
}

/// Opens the shown page's editor and types at its end.
pub(super) fn type_into_page(rt: &mut Runtime<State>, text: &str) {
    rt.click("autowiki/edit");
    run(rt, 0.1);
    type_text(rt, text);
}

pub(super) fn editor(rt: &Runtime<State>) -> Option<&Editor> {
    rt.state.autowiki_ui.editor.as_ref()
}

pub(super) fn says(rt: &Runtime<State>, words: &str) -> bool {
    rt.elements()
        .iter()
        .any(|e| !e.exiting && e.text.as_deref().is_some_and(|t| t.contains(words)))
}

/// Every file under `dir` whose name ends with `end`.
pub(super) fn files(dir: &Path, end: &str) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            out.extend(files(&path, end));
        } else if path.to_string_lossy().ends_with(end) {
            out.push(path);
        }
    }
    out
}

/// How many files the drafts take, locks included.
pub(super) fn draft_files(config: &Path) -> usize {
    files(config, "")
        .iter()
        .filter(|f| f.to_string_lossy().contains("/drafts/"))
        .count()
}

#[test]
fn a_restart_keeps_pages_history_and_the_half_written_edit() {
    let (repo, config) = (Repo::new(), tempfile::tempdir().unwrap());
    let mut rt = window(&repo, config.path());
    assert!(!says(&rt, "Session only"), "these pages last");
    create(&mut rt, "Home", "Runs on Rust. ");
    type_into_page(&mut rt, "See [[Deploy]].");
    ctrl_s(&mut rt);
    create(&mut rt, "Deploy", "Ask the sweeper.");
    rt.update(|s, _| {
        let id = page_id(s, "Home");
        open_page(s, id);
    });
    run(&mut rt, 0.1);
    let first = page(&rt.state, "Home").revisions[0].id;
    let home = page_id(&rt.state, "Home");
    rt.update(|s, tx| restore(s, home, first, tx));
    run(&mut rt, 0.1);
    type_into_page(&mut rt, "Half a thou");
    // Slice dies: nothing gets to clean up, and only what was written a second after typing is left.
    run(&mut rt, 1.2);
    let before = rt.state.autowiki.pages.clone();
    drop(rt);

    let mut rt = window(&repo, config.path());
    let sorted = |mut pages: Vec<Page>| {
        pages.sort_by_key(|p| p.id);
        pages
    };
    assert_eq!(sorted(rt.state.autowiki.pages.clone()), sorted(before));
    let home = page(&rt.state, "Home");
    assert_eq!((home.revisions.len(), home.body()), (3, "Runs on Rust. \n"));
    assert_eq!(home.owner(), Owner::You);
    let e = editor(&rt).expect("the edit is open again");
    assert_eq!(
        (e.page, e.body.text.as_str()),
        (Some(home.id), "Runs on Rust. \nHalf a thou")
    );
    assert!(rt.find("autowiki/editor/body").is_some());
    assert!(!e.body.focused, "it doesn't take the keyboard");

    // It can still be saved, and then nothing is left of the draft.
    rt.click("autowiki/editor/save");
    run(&mut rt, 0.2);
    assert_eq!(
        page(&rt.state, "Home").body(),
        "Runs on Rust. \nHalf a thou\n"
    );
    assert_eq!(draft_files(config.path()), 0);
    rt.update(|s, _| s.autowiki_ui.search = TextEdit::new("sweeper"));
    run(&mut rt, 0.1);
    assert_eq!(
        visible(&rt.state)
            .iter()
            .map(|p| p.title())
            .collect::<Vec<_>>(),
        ["Deploy"]
    );
    drop(rt);
    assert!(editor(&window(&repo, config.path())).is_none());
}

#[test]
fn a_new_pages_draft_survives_quitting_and_goes_when_discarded() {
    let (repo, config) = (Repo::new(), tempfile::tempdir().unwrap());
    let mut rt = window(&repo, config.path());
    rt.click("autowiki/new");
    run(&mut rt, 0.1);
    type_text(&mut rt, "Oncall");
    // Quit at once: too soon for the poll.
    drafts::flush(&mut rt.state);
    drop(rt);

    let mut rt = window(&repo, config.path());
    let e = editor(&rt).expect("open again");
    assert_eq!((e.page, e.title.text.as_str()), (None, "Oncall"));
    rt.click("autowiki/editor/cancel");
    run(&mut rt, 0.3);
    rt.click("autowiki/discard/confirm");
    run(&mut rt, 0.3);
    drop(rt);
    let rt = window(&repo, config.path());
    assert!(editor(&rt).is_none());
    assert_eq!(draft_files(config.path()), 0);
}

#[test]
fn typing_without_a_pause_is_kept_and_taking_it_back_drops_the_draft() {
    let (repo, config) = (Repo::new(), tempfile::tempdir().unwrap());
    let mut rt = window(&repo, config.path());
    create(&mut rt, "Home", "Hi");
    type_into_page(&mut rt, "a");
    for _ in 0..20 {
        type_text(&mut rt, "a");
    }
    assert_eq!(
        draft_files(config.path()),
        2,
        "a draft and its lock, after two seconds of steady typing"
    );
    let opened = page(&rt.state, "Home").body().to_owned();
    rt.update(|s, _| s.autowiki_ui.editor.as_mut().unwrap().body = TextEdit::new(opened));
    run(&mut rt, 1.2);
    assert_eq!(draft_files(config.path()), 0);
}

#[test]
fn a_draft_of_a_page_that_was_saved_isnt_offered_again() {
    let (repo, config) = (Repo::new(), tempfile::tempdir().unwrap());
    let mut rt = window(&repo, config.path());
    create(&mut rt, "Home", "Hi");
    let home = page(&rt.state, "Home").clone();
    // Slice stopped after writing the page and before dropping the drafts.
    let store = rt.state.autowiki.store().unwrap().clone();
    let draft = Draft {
        title: "Home".into(),
        body: "Hi".into(),
        ..Draft::default()
    };
    store.new_draft().unwrap().write(&draft).unwrap();
    store
        .new_draft()
        .unwrap()
        .write(&Draft {
            page: Some(home.id),
            base: 0,
            ..draft
        })
        .unwrap();
    drop(rt);
    let rt = window(&repo, config.path());
    assert!(editor(&rt).is_none());
}

#[test]
fn two_repositories_keep_their_own_wiki_and_draft() {
    let (one, two, config) = (Repo::new(), Repo::new(), tempfile::tempdir().unwrap());
    let mut rt = window(&one, config.path());
    create(&mut rt, "Home", "One");
    type_into_page(&mut rt, "draft of one");
    let first = rt.state.active_repo;

    let root = two.root.clone();
    rt.update(|s, tx| crate::local::open(s, crate::local::Open::Existing(root), tx));
    settle(&mut rt);
    rt.update(|s, _| s.navigate(Route::AutoWiki));
    settle(&mut rt);
    assert!(rt.state.autowiki.pages.is_empty() && editor(&rt).is_none());
    create(&mut rt, "Home", "Two");

    rt.update(|s, tx| crate::local::select(s, first, tx));
    settle(&mut rt);
    assert_eq!(page(&rt.state, "Home").body(), "One\n");
    assert_eq!(editor(&rt).unwrap().body.text, "One\ndraft of one");
    drop(rt);

    let rt = window(&two, config.path());
    assert_eq!(
        (page(&rt.state, "Home").body(), editor(&rt).is_none()),
        ("Two\n", true)
    );
    let rt = window(&one, config.path());
    assert_eq!(page(&rt.state, "Home").body(), "One\n");
    assert_eq!(editor(&rt).unwrap().body.text, "One\ndraft of one");
}

#[test]
fn the_demo_never_writes() {
    let (repo, config) = (Repo::new(), tempfile::tempdir().unwrap());
    let mut rt = window(&repo, config.path());
    rt.update(|s, tx| crate::local::select(s, 0, tx));
    settle(&mut rt);
    rt.update(|s, _| s.navigate(Route::AutoWiki));
    settle(&mut rt);
    create(&mut rt, "Scratch", "Demo");
    type_into_page(&mut rt, "more");
    run(&mut rt, 1.5);
    assert!(
        find(&rt.state, "Contributing").is_some(),
        "the sample pages"
    );
    assert_eq!(
        files(&config.path().join("wiki"), ""),
        Vec::<std::path::PathBuf>::new()
    );
}

#[test]
fn the_second_window_to_save_keeps_its_text_and_says_why() {
    let (repo, config) = (Repo::new(), tempfile::tempdir().unwrap());
    let mut one = window(&repo, config.path());
    create(&mut one, "Home", "Hi. ");
    let mut two = window(&repo, config.path());
    type_into_page(&mut two, "From two.");
    type_into_page(&mut one, "From one.");
    ctrl_s(&mut one);
    assert!(editor(&one).is_none());

    ctrl_s(&mut two);
    let e = editor(&two).expect("still open");
    assert_eq!(e.body.text, "Hi. \nFrom two.");
    assert!(says(&two, "has changed since you started this edit"));
    assert_eq!(
        page(&two.state, "Home").body(),
        "Hi. \nFrom one.\n",
        "the page behind it is the newer one"
    );
    // Trying again doesn't wear it down, and the text survives a restart too.
    ctrl_s(&mut two);
    run(&mut two, 1.2);
    drop(two);
    let two = window(&repo, config.path());
    assert_eq!(editor(&two).unwrap().body.text, "Hi. \nFrom two.");
    assert!(says(&two, "has changed since you started this edit"));
    assert_eq!(page(&two.state, "Home").revisions.len(), 2);
}

#[test]
fn a_page_deleted_in_another_window_isnt_brought_back() {
    let (repo, config) = (Repo::new(), tempfile::tempdir().unwrap());
    let mut one = window(&repo, config.path());
    create(&mut one, "Home", "Hi. ");
    let mut two = window(&repo, config.path());
    type_into_page(&mut two, "Mine.");
    one.click("autowiki/delete");
    run(&mut one, 0.3);
    one.click("autowiki/delete-dialog/confirm");
    run(&mut one, 0.3);
    ctrl_s(&mut two);
    assert_eq!(editor(&two).unwrap().body.text, "Hi. \nMine.");
    assert!(says(&two, "This page was deleted"));
    assert!(two.state.autowiki.pages.is_empty());
}

#[test]
fn editing_starts_from_what_another_window_saved() {
    let (repo, config) = (Repo::new(), tempfile::tempdir().unwrap());
    let mut one = window(&repo, config.path());
    create(&mut one, "Home", "Hi. ");
    let mut two = window(&repo, config.path());
    type_into_page(&mut one, "From one. ");
    ctrl_s(&mut one);
    type_into_page(&mut two, "From two.");
    ctrl_s(&mut two);
    assert_eq!(
        page(&two.state, "Home").body(),
        "Hi. \nFrom one. \nFrom two.\n"
    );
}

#[test]
fn a_disk_that_refuses_keeps_the_editor_open_until_it_doesnt() {
    let (repo, config) = (Repo::new(), tempfile::tempdir().unwrap());
    let mut rt = window(&repo, config.path());
    create(&mut rt, "Home", "Hi. ");
    let lock = files(config.path(), "/lock").remove(0);
    let dir = lock.parent().unwrap();
    fs::create_dir_all(dir.join("drafts")).unwrap();
    let allow = |mode: u32| {
        for folder in [dir.join("pages"), dir.join("drafts"), dir.to_owned()] {
            fs::set_permissions(folder, fs::Permissions::from_mode(mode)).unwrap();
        }
    };
    allow(0o500);
    type_into_page(&mut rt, "More.");
    run(&mut rt, 1.2);
    assert!(says(&rt, "can't keep a draft of this: Permission denied"));
    ctrl_s(&mut rt);
    assert_eq!(editor(&rt).unwrap().body.text, "Hi. \nMore.");
    assert!(says(&rt, "Slice couldn't save this: Permission denied"));
    assert_eq!(page(&rt.state, "Home").body(), "Hi. \n");

    allow(0o700);
    ctrl_s(&mut rt);
    assert!(editor(&rt).is_none());
    assert_eq!(page(&rt.state, "Home").body(), "Hi. \nMore.\n");
}

#[test]
fn the_page_list_says_what_it_leaves_out() {
    let (repo, config) = (Repo::new(), tempfile::tempdir().unwrap());
    let mut rt = window(&repo, config.path());
    for title in ["Home", "Newer", "Broken"] {
        create(&mut rt, title, "Hi");
    }
    let file = |title: &str| {
        files(
            config.path(),
            &format!("{}.json", page_id(&rt.state, title)),
        )
        .remove(0)
    };
    let newer = format!(r#"{{"version":{}}}"#, slice_core::wiki::VERSION + 1);
    fs::write(file("Newer"), newer).unwrap();
    fs::write(file("Broken"), "{").unwrap();
    drop(rt);
    let rt = window(&repo, config.path());
    assert_eq!(rt.state.autowiki.pages.len(), 1);
    assert!(says(&rt, "1 page was made by a newer Slice"));
    assert!(says(&rt, "A damaged wiki file was set aside"));
}

#[test]
fn a_checkout_without_a_git_name_isnt_signed_by_the_request_for_one() {
    let (repo, config) = (Repo::new(), tempfile::tempdir().unwrap());
    let mut rt = window(&repo, config.path());
    rt.update(|s, _| {
        s.settings.git_name.clear();
        s.account.login = "Set Git identity".into();
    });
    create(&mut rt, "Home", "Hi");
    assert_eq!(page(&rt.state, "Home").current().author, "Unknown");
}

/// Makes the drafts of the only wiki in `config` refuse (0o500) or take (0o700) writes.
fn allow_drafts(config: &Path, mode: u32) {
    let drafts = files(config, "/lock")[0].with_file_name("drafts");
    fs::create_dir_all(&drafts).unwrap();
    fs::set_permissions(drafts, fs::Permissions::from_mode(mode)).unwrap();
}

#[test]
fn a_new_page_over_an_open_edit_keeps_the_edit() {
    let (repo, config) = (Repo::new(), tempfile::tempdir().unwrap());
    let mut rt = window(&repo, config.path());
    create(&mut rt, "Home", "Hi. ");
    type_into_page(&mut rt, "Precious");
    rt.click("autowiki/new");
    run(&mut rt, 0.1);
    let e = editor(&rt).unwrap();
    assert_eq!((e.page, e.title.text.as_str()), (None, ""));
    rt.click("autowiki/editor/cancel");
    run(&mut rt, 0.1);
    rt.click("autowiki/edit");
    run(&mut rt, 0.1);
    assert_eq!(editor(&rt).unwrap().body.text, "Hi. \nPrecious");
}

#[test]
fn an_edit_that_cant_be_kept_isnt_replaced_by_a_new_page() {
    let (repo, config) = (Repo::new(), tempfile::tempdir().unwrap());
    let mut rt = window(&repo, config.path());
    create(&mut rt, "Home", "Hi. ");
    allow_drafts(config.path(), 0o500);
    type_into_page(&mut rt, "Precious");
    rt.click("autowiki/new");
    run(&mut rt, 0.1);
    assert_eq!(editor(&rt).unwrap().body.text, "Hi. \nPrecious");
    assert!(says(
        &rt,
        "can't keep a draft of this edit: Permission denied"
    ));
    allow_drafts(config.path(), 0o700);
}

#[test]
fn an_edit_that_couldnt_be_kept_before_a_switch_is_said_and_tried_again() {
    for quit_at_once in [false, true] {
        let (one, two, config) = (Repo::new(), Repo::new(), tempfile::tempdir().unwrap());
        let mut rt = window(&one, config.path());
        create(&mut rt, "Home", "One");
        allow_drafts(config.path(), 0o500);
        type_into_page(&mut rt, "precious");
        let root = two.root.clone();
        rt.update(|s, tx| crate::local::open(s, crate::local::Open::Existing(root), tx));
        settle(&mut rt);
        assert!(says(&rt, "can't keep a draft of your AutoWiki edit in"));
        allow_drafts(config.path(), 0o700);
        if quit_at_once {
            drafts::flush(&mut rt.state);
        } else {
            run(&mut rt, 6.0);
        }
        drop(rt);
        let rt = window(&one, config.path());
        assert_eq!(editor(&rt).unwrap().body.text, "One\nprecious");
    }
}

#[test]
fn a_folder_that_cant_be_read_for_a_moment_doesnt_lock_the_editor_out() {
    let (repo, config) = (Repo::new(), tempfile::tempdir().unwrap());
    let mut rt = window(&repo, config.path());
    create(&mut rt, "Home", "Hi. ");
    type_into_page(&mut rt, "More.");
    run(&mut rt, 1.2);
    let pages = files(config.path(), "/lock")[0].with_file_name("pages");
    let allow = |mode: u32| fs::set_permissions(&pages, fs::Permissions::from_mode(mode)).unwrap();
    allow(0o000);
    ctrl_s(&mut rt);
    assert!(says(&rt, "Slice couldn't save this: Permission denied"));
    // Nor when the window opens while it can't be read.
    drop(rt);
    let mut rt = window(&repo, config.path());
    assert_eq!(editor(&rt).unwrap().body.text, "Hi. \nMore.");
    assert!(!says(&rt, "deleted"));
    allow(0o700);
    rt.click("autowiki/editor/save");
    run(&mut rt, 0.2);
    assert!(editor(&rt).is_none());
    assert_eq!(page(&rt.state, "Home").body(), "Hi. \nMore.\n");
}

#[test]
fn a_missing_page_is_only_called_damaged_when_it_was() {
    let (repo, config) = (Repo::new(), tempfile::tempdir().unwrap());
    let mut one = window(&repo, config.path());
    create(&mut one, "Home", "Hi. ");
    create(&mut one, "Broken", "x");
    let broken = format!("{}.json", page_id(&one.state, "Broken"));
    fs::write(files(config.path(), &broken).remove(0), "{").unwrap();
    let mut two = window(&repo, config.path());
    type_into_page(&mut two, "Mine");
    let home = page_id(&one.state, "Home");
    one.state.autowiki.delete(home, 1).unwrap();
    ctrl_s(&mut two);
    assert!(says(&two, "This page was deleted."));
}

#[test]
fn a_summary_typed_first_is_kept_too() {
    let (repo, config) = (Repo::new(), tempfile::tempdir().unwrap());
    let mut rt = window(&repo, config.path());
    create(&mut rt, "Home", "Hi");
    rt.click("autowiki/edit");
    run(&mut rt, 0.1);
    rt.click("autowiki/editor/summary");
    run(&mut rt, 0.1);
    type_text(&mut rt, "Why I did it");
    run(&mut rt, 1.2);
    drop(rt);
    let rt = window(&repo, config.path());
    assert_eq!(editor(&rt).unwrap().summary.text, "Why I did it");
}

#[test]
fn where_nothing_is_saved_a_new_page_asks_before_the_open_edit_goes() {
    let repo = Repo::new();
    let mut local = open_local_after(&repo, |s| s.local.config = None);
    local.update(|s, _| s.navigate(Route::AutoWiki));
    settle(&mut local);
    create(&mut local, "Home", "Hi. ");
    for mut rt in [local, open_on("Contributing")] {
        type_into_page(&mut rt, "Precious");
        rt.click("autowiki/new");
        run(&mut rt, 0.1);
        assert_eq!(rt.state.autowiki_ui.confirm, Some(Confirm::Discard));
        assert!(editor(&rt).unwrap().body.text.contains("Precious"));
    }
}

#[test]
fn escape_asks_before_a_summary_typed_on_its_own_goes() {
    let (repo, config) = (Repo::new(), tempfile::tempdir().unwrap());
    let mut rt = window(&repo, config.path());
    create(&mut rt, "Home", "Hi");
    rt.click("autowiki/edit");
    run(&mut rt, 0.1);
    rt.click("autowiki/editor/summary");
    run(&mut rt, 0.1);
    type_text(&mut rt, "Why");
    press(&mut rt, Key::Escape);
    assert_eq!(rt.state.autowiki_ui.confirm, Some(Confirm::Discard));
}

#[test]
fn a_title_freed_in_another_window_can_be_used() {
    let (repo, config) = (Repo::new(), tempfile::tempdir().unwrap());
    let mut one = window(&repo, config.path());
    create(&mut one, "Home", "Hi. ");
    let mut two = window(&repo, config.path());
    two.click("autowiki/new");
    run(&mut two, 0.1);
    type_text(&mut two, "Home");
    two.click("autowiki/editor/body");
    run(&mut two, 0.1);
    type_text(&mut two, "Mine");
    ctrl_s(&mut two);
    assert!(editor(&two).is_some(), "still taken");
    let home = page_id(&one.state, "Home");
    one.state.autowiki.delete(home, 1).unwrap();
    ctrl_s(&mut two);
    assert!(editor(&two).is_none());
    assert_eq!(page(&two.state, "Home").body(), "Mine\n");
}

#[test]
fn edits_stay_with_their_repository_through_switches_and_another_windows_save() {
    let (one, two, config) = (Repo::new(), Repo::new(), tempfile::tempdir().unwrap());
    let open = |rt: &mut Runtime<State>, repo: &Repo| {
        let root = repo.root.clone();
        rt.update(|s, tx| crate::local::open(s, crate::local::Open::Existing(root), tx));
        settle(rt);
        rt.update(|s, _| s.navigate(Route::AutoWiki));
        settle(rt);
    };
    let mut rt = window(&one, config.path());
    create(&mut rt, "Home", "One. ");
    type_into_page(&mut rt, "edit one");
    open(&mut rt, &two);
    assert!(editor(&rt).is_none());
    create(&mut rt, "Home", "Two. ");
    type_into_page(&mut rt, "edit two");
    let mut other = window(&one, config.path());
    assert!(editor(&other).is_none(), "the first window still has it");
    type_into_page(&mut other, "elsewhere");
    ctrl_s(&mut other);
    open(&mut rt, &one);
    assert_eq!(editor(&rt).unwrap().body.text, "One. \nedit one");
    assert!(says(&rt, "has changed since you started this edit"));
    open(&mut rt, &two);
    assert_eq!(editor(&rt).unwrap().body.text, "Two. \nedit two");
}

#[test]
fn the_page_being_edited_is_the_one_marked_after_a_restart() {
    let (repo, config) = (Repo::new(), tempfile::tempdir().unwrap());
    let mut rt = window(&repo, config.path());
    create(&mut rt, "Home", "Hi");
    create(&mut rt, "Deploy", "Ask. ");
    type_into_page(&mut rt, "Half");
    run(&mut rt, 1.2);
    drop(rt);
    let mut rt = window(&repo, config.path());
    assert_eq!(current(&rt.state).unwrap().title(), "Deploy");
    rt.click("autowiki/editor/cancel");
    run(&mut rt, 0.1);
    rt.update(|s, _| discard(s));
    assert_eq!(current(&rt.state).unwrap().title(), "Deploy");
}
