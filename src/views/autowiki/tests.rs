//! AutoWiki interaction tests: the real app (view, `on_key`, `poll`) driven by clicks,
//! typing and shortcuts on Rune's virtual clock.

use rune::{App, Env, Key, KeyEvent, Mods, Runtime};

use super::*;
use slice_core::wiki::{NEW_GROUP, Origin};

fn app() -> Runtime<State> {
    let mut rt = App::new(crate::spec()).headless_runtime((1440.0, 900.0), Env::new(true, 1.0));
    rt.frame(0.0);
    rt
}

/// Time passes, and what was asked of the disk by then lands.
fn run(rt: &mut Runtime<State>, secs: f64) {
    frames(rt, secs);
    let start = std::time::Instant::now();
    while rt.state.autowiki.busy() {
        assert!(start.elapsed().as_secs() < 15, "the wiki's thread is stuck");
        std::thread::sleep(std::time::Duration::from_millis(1));
        frames(rt, 0.02);
    }
}

/// Time passes, whatever the disk does.
fn frames(rt: &mut Runtime<State>, secs: f64) {
    for _ in 0..(secs * 60.0).ceil() as usize {
        rt.frame(1.0 / 60.0);
    }
}

fn press(rt: &mut Runtime<State>, key: Key) {
    rt.key(KeyEvent { key, mods: Mods::default() });
    run(rt, 0.1);
}

fn type_text(rt: &mut Runtime<State>, s: &str) {
    press(rt, Key::Text(s.into()));
}

fn ctrl_s(rt: &mut Runtime<State>) {
    rt.key(KeyEvent { key: Key::Command('s'), mods: Mods { cmd: true, ctrl: true, ..Mods::default() } });
    run(rt, 0.1);
}

fn page_id(s: &State, title: &str) -> PageId {
    find(s, title).unwrap_or_else(|| panic!("page {title}")).id
}

fn page<'a>(s: &'a State, title: &str) -> &'a Page {
    find(s, title).unwrap_or_else(|| panic!("page {title}"))
}

/// The AutoWiki open on `title`.
fn open_on(title: &str) -> Runtime<State> {
    let mut rt = app();
    rt.click("sidebar/more");
    run(&mut rt, 0.1);
    rt.click("sidebar/autowiki");
    run(&mut rt, 0.2);
    let id = page_id(&rt.state, title);
    rt.click(&format!("autowiki/page/{id}"));
    run(&mut rt, 0.2);
    rt
}

#[test]
fn sidebar_and_page_list_navigate() {
    let mut rt = app();
    rt.click("sidebar/more");
    run(&mut rt, 0.1);
    rt.click("sidebar/autowiki");
    run(&mut rt, 0.2);
    assert_eq!(rt.state.route, Route::AutoWiki);
    assert_eq!(current(&rt.state).map(|p| p.title()), Some("Home"), "Home opens first");
    assert!(rt.find("autowiki/body").is_some(), "the page is drawn");

    let id = page_id(&rt.state, "Architecture");
    rt.click(&format!("autowiki/page/{id}"));
    run(&mut rt, 0.2);
    assert_eq!(current(&rt.state).map(|p| p.title()), Some("Architecture"));

    // History and back.
    rt.click("autowiki/history-button");
    run(&mut rt, 0.2);
    assert_eq!(rt.state.autowiki_ui.mode, Mode::History);
    assert!(rt.find("autowiki/diff-card").is_some(), "the newest revision's diff shows");
    press(&mut rt, Key::Escape);
    assert_eq!(rt.state.autowiki_ui.mode, Mode::Read);
}

#[test]
fn links_resolve_by_name() {
    let mut rt = open_on("Home");
    // Links match whatever the case, spaces, `-` or `_`.
    for name in ["Getting started", "getting-started", "GETTING_STARTED", "  getting   started "] {
        assert_eq!(find(&rt.state, name).map(|p| p.title()), Some("Getting started"), "{name:?}");
    }
    // Every link on Home goes to a page that exists.
    let links = markup::page_links(page(&rt.state, "Home").body());
    assert!(links.len() >= 6);
    assert!(links.iter().all(|l| find(&rt.state, l).is_some()), "{links:?}");

    rt.update(|s, tx| open_link(s, &markup::Target::Page("Release process".into()).id(), tx));
    run(&mut rt, 0.1);
    assert_eq!(current(&rt.state).map(|p| p.title()), Some("Release process"));
    assert!(rt.state.autowiki_ui.confirm.is_none());

    // A URL only toasts.
    rt.update(|s, tx| open_link(s, "url:https://example.com", tx));
    run(&mut rt, 0.1);
    assert_eq!(current(&rt.state).map(|p| p.title()), Some("Release process"));
    assert!(rt.state.toasts.iter().any(|t| t.message.contains("example.com")));
}

#[test]
fn a_missing_link_offers_to_create_the_page() {
    let mut rt = open_on("Getting started");
    let links = markup::page_links(page(&rt.state, "Getting started").body());
    assert!(links.iter().any(|l| l == "Local ledger sandbox"));
    assert!(find(&rt.state, "Local ledger sandbox").is_none(), "not written yet");

    rt.update(|s, tx| open_link(s, &markup::Target::Page("Local ledger sandbox".into()).id(), tx));
    run(&mut rt, 0.3);
    assert_eq!(rt.state.autowiki_ui.confirm, Some(Confirm::Create("Local ledger sandbox".into())));
    rt.click("autowiki/create-dialog/confirm");
    run(&mut rt, 0.3);
    let e = rt.state.autowiki_ui.editor.as_ref().expect("the editor opens");
    assert_eq!((e.page, e.title.text.as_str()), (None, "Local ledger sandbox"));

    type_text(&mut rt, "Run the ledger in Docker with no network.");
    ctrl_s(&mut rt);
    let n = rt.state.autowiki.pages.len();
    let p = find(&rt.state, "Local ledger sandbox").expect("created");
    assert_eq!(p.body(), "Run the ledger in Docker with no network.\n");
    assert_eq!(p.group, NEW_GROUP);
    assert_eq!(current(&rt.state).map(|p| p.id), Some(p.id), "the new page shows");
    assert!(rt.state.autowiki_ui.editor.is_none());
    assert_eq!(n, 9);
}

#[test]
fn saving_adds_a_revision() {
    let mut rt = open_on("Contributing");
    let before = page(&rt.state, "Contributing").revisions.len();

    press(&mut rt, Key::Text("e".into()));
    assert!(rt.state.autowiki_ui.editor.is_some(), "E edits");
    rt.click("autowiki/editor/body");
    run(&mut rt, 0.1);
    rt.key(KeyEvent { key: Key::End, mods: Mods { cmd: true, ctrl: true, ..Mods::default() } });
    run(&mut rt, 0.1);
    type_text(&mut rt, "Ask in #payments-dev when stuck.");
    rt.click("autowiki/editor/summary");
    run(&mut rt, 0.1);
    type_text(&mut rt, "Where to ask");
    rt.click("autowiki/editor/save");
    run(&mut rt, 0.2);

    let p = page(&rt.state, "Contributing");
    assert_eq!(p.revisions.len(), before + 1, "a revision was added");
    let r = p.current();
    assert!(r.body.contains("Ask in #payments-dev when stuck."));
    assert_eq!((r.author.as_str(), r.summary.as_str(), age(r.at, now())), ("kk", "Where to ask", "just now".to_owned()));
    assert!(rt.state.autowiki_ui.editor.is_none(), "the editor closes");
    assert!(p.revisions.windows(2).all(|w| w[0].id < w[1].id), "revision ids grow");

    // Saving with nothing changed adds nothing.
    press(&mut rt, Key::Text("e".into()));
    ctrl_s(&mut rt);
    assert_eq!(page(&rt.state, "Contributing").revisions.len(), before + 1);
}

#[test]
fn cancel_with_changes_asks_first() {
    let mut rt = open_on("Home");
    let before = page(&rt.state, "Home").revisions.len();
    // No changes: Esc just closes.
    press(&mut rt, Key::Text("e".into()));
    press(&mut rt, Key::Escape);
    assert!(rt.state.autowiki_ui.editor.is_none() && rt.state.autowiki_ui.confirm.is_none());

    press(&mut rt, Key::Text("e".into()));
    type_text(&mut rt, "Draft ");
    press(&mut rt, Key::Escape);
    assert_eq!(rt.state.autowiki_ui.confirm, Some(Confirm::Discard), "unsaved changes: ask");
    rt.click("autowiki/discard/cancel");
    run(&mut rt, 0.3);
    assert!(rt.state.autowiki_ui.editor.as_ref().is_some_and(|e| e.body.text.ends_with("Draft ")), "kept editing");

    rt.click("autowiki/editor/cancel");
    run(&mut rt, 0.3);
    rt.click("autowiki/discard/confirm");
    run(&mut rt, 0.3);
    assert!(rt.state.autowiki_ui.editor.is_none());
    assert_eq!(page(&rt.state, "Home").revisions.len(), before, "nothing saved");
}

#[test]
fn restoring_saves_the_old_text_as_a_new_revision() {
    let mut rt = app();
    scene_history(&mut rt.state);
    run(&mut rt, 0.2);
    let p = page(&rt.state, "Runbook: Refund failures").clone();
    let picked = p.revisions[1].clone();
    rt.click("autowiki/restore");
    run(&mut rt, 0.2);
    let after = page(&rt.state, "Runbook: Refund failures");
    assert_eq!(after.revisions.len(), p.revisions.len() + 1);
    assert_eq!(after.body(), picked.body, "the page reads as revision 2 again");
    assert!(after.current().summary.starts_with("Restore revision 2"));
    assert_eq!(rt.state.autowiki_ui.revision, Some(after.current().id), "the restore is picked");
    assert!(rt.find("autowiki/restore").is_none(), "the newest revision can't be restored");
}

#[test]
fn deleting_a_page_after_confirmation() {
    let mut rt = open_on("Idempotency keys");
    let n = rt.state.autowiki.pages.len();
    rt.click("autowiki/delete");
    run(&mut rt, 0.3);
    rt.click("autowiki/delete-dialog/cancel");
    run(&mut rt, 0.3);
    assert_eq!(rt.state.autowiki.pages.len(), n, "cancel keeps it");

    rt.click("autowiki/delete");
    run(&mut rt, 0.3);
    rt.click("autowiki/delete-dialog/confirm");
    run(&mut rt, 0.3);
    assert_eq!(rt.state.autowiki.pages.len(), n - 1);
    assert!(find(&rt.state, "Idempotency keys").is_none());
    assert_eq!(current(&rt.state).map(|p| p.title()), Some("Home"), "back to the first page");

    // Delete everything: the empty AutoWiki offers a first page.
    rt.update(|s, _| s.autowiki.pages.clear());
    run(&mut rt, 0.2);
    assert!(rt.find("autowiki/empty").is_some());
    rt.click("autowiki/empty-create");
    run(&mut rt, 0.2);
    assert_eq!(rt.state.autowiki_ui.editor.as_ref().map(|e| e.title.text.as_str()), Some("Home"));
}

#[test]
fn the_filter_matches_titles_and_text() {
    let mut rt = open_on("Home");
    rt.click("autowiki/search");
    run(&mut rt, 0.1);
    type_text(&mut rt, "sweeper");
    let titles: Vec<&str> = visible(&rt.state).into_iter().map(|p| p.title()).collect();
    assert!(titles.contains(&"Runbook: Refund failures") && titles.contains(&"Architecture"), "{titles:?}");
    assert!(!titles.contains(&"Contributing"));

    rt.update(|s, _| s.autowiki_ui.search = TextEdit::new("Release"));
    run(&mut rt, 0.1);
    assert_eq!(visible(&rt.state).first().map(|p| p.title()), Some("Release process"));

    rt.update(|s, _| s.autowiki_ui.search = TextEdit::new("kubernetes"));
    run(&mut rt, 0.1);
    assert!(visible(&rt.state).is_empty());
    assert!(rt.find("autowiki/no-results").is_some());
    rt.click("autowiki/search-create");
    run(&mut rt, 0.2);
    assert_eq!(rt.state.autowiki_ui.editor.as_ref().map(|e| e.title.text.as_str()), Some("kubernetes"));
}

#[test]
fn letter_keys_do_nothing_while_typing() {
    let mut rt = open_on("Home");
    // In the filter, E and H are just letters.
    rt.click("autowiki/search");
    run(&mut rt, 0.1);
    type_text(&mut rt, "e");
    type_text(&mut rt, "h");
    assert_eq!(rt.state.autowiki_ui.search.text, "eh");
    assert!(rt.state.autowiki_ui.editor.is_none(), "E didn't open the editor");
    assert_eq!(rt.state.autowiki_ui.mode, Mode::Read, "H didn't open History");
    press(&mut rt, Key::Escape);
    assert_eq!(rt.state.autowiki_ui.search.text, "", "Esc clears the filter");

    // The guard itself: with a text field focused, on_key leaves letters alone.
    let mut handled = true;
    rt.update(|_, tx| tx.focus("autowiki/search", false));
    run(&mut rt, 0.1);
    rt.update(|s, tx| handled = on_key(s, &KeyEvent { key: Key::Text("e".into()), mods: Mods::default() }, tx));
    assert!(!handled && rt.state.autowiki_ui.editor.is_none());

    // In the editor, letters are text.
    rt.click("autowiki/list-pane");
    run(&mut rt, 0.1);
    rt.click(&format!("autowiki/page/{}", page_id(&rt.state, "Home")));
    run(&mut rt, 0.1);
    press(&mut rt, Key::Text("e".into()));
    assert!(rt.state.autowiki_ui.editor.is_some());
    type_text(&mut rt, "h");
    type_text(&mut rt, "e");
    let e = rt.state.autowiki_ui.editor.as_ref().unwrap();
    assert!(e.body.text.ends_with("\nhe"), "typed into the page");
    assert_eq!(rt.state.autowiki_ui.mode, Mode::Read);
}

#[test]
fn a_fence_or_heading_right_after_a_list_item_is_its_own_block() {
    let blocks = markup::parse("1. Install:\n```sh\npnpm i\n\npnpm dev\n```\n\n## Next\n");
    let heading = blocks
        .iter()
        .any(|b| matches!(b, markup::Block::Heading { text, .. } if text == "Next"));
    let code = blocks
        .iter()
        .any(|b| matches!(b, markup::Block::Code { lang, lines } if lang == "sh" && lines.len() == 3));
    let under = markup::parse("- item\n## Next\n");
    let under_ok = under
        .iter()
        .any(|b| matches!(b, markup::Block::Heading { .. }));
    assert!(heading && code && under_ok, "fence: {blocks:#?}\nheading: {under:#?}");
}

#[path = "tests/saved.rs"]
mod saved;

#[path = "tests/slow.rs"]
mod slow;

#[path = "tests/setup.rs"]
mod setup_screens;

#[path = "tests/sources.rs"]
mod sources_below;

#[path = "tests/proposals.rs"]
mod proposals;

#[path = "tests/updates.rs"]
mod updates_kept;

#[path = "tests/custom.rs"]
mod custom_setup;
