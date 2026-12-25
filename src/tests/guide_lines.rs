//! Guided review keeps a file's drawn lines between frames (`rune::memo::region_with`): typing
//! a comment builds only the file it's on, moving down the line numbers only the file under the
//! pointer, and everything the lines draw from builds them again.
use rune::{PhysicalInput, PhysicalKeyCode};

use super::*;
use crate::guide::{LineComment, Severity, Side};
use crate::mock_guide as mg;
use crate::state::{DiffMode, ReviewLayout};
use crate::views::diff::select::Sel;
use crate::views::review::chapters::lines::{file_key, gutter_key};
use crate::views::review::dialogs;
use crate::views::review::drafts::LINE_COMPOSER;
use crate::views::review::frame::{self, READ, Stop};

// Where `mock_guide::pr_1482_files` puts them.
const SERVICE: usize = 0;
const CLIENT: usize = 1;
const MIGRATION: usize = 2;
const BACKFILL: usize = 3;

/// Long enough for colours and "+" to finish fading in, so what is drawn can be compared.
fn settle(rt: &mut Runtime<State>) {
    run(rt, 0.6);
}

fn body(fi: usize) -> String {
    format!("{}/body", file_key(fi))
}

/// The full diff of #1482 beside its guide, in a window tall enough for the first files.
fn full_diff(carry_over: bool) -> Runtime<State> {
    let mut rt = app();
    rt.set_viewport((1440.0, 3000.0), 1.0);
    rt.update(|s, _| {
        dialogs::ready_1482(s);
        if !carry_over {
            s.review.as_mut().unwrap().carry_over.clear();
        }
        s.settings.review_layout = ReviewLayout::SideBySide;
        frame::go(s, Stop::Briefing, 0);
    });
    settle(&mut rt);
    rt
}

/// The build of each file's lines on show, by position: a new number each time they are built
/// from new inputs, `None` for a file built every time.
fn versions(rt: &Runtime<State>) -> Vec<(String, Option<u64>)> {
    let all: Vec<_> = rt
        .elements()
        .into_iter()
        .filter(|e| !e.exiting)
        .filter_map(|e| e.key.filter(|k| k.starts_with("review/file/") && k.ends_with("/body")).map(|k| (k, e.memo.map(|m| m.1))))
        .collect();
    assert!(!all.is_empty(), "a diff is open");
    all
}

fn version(rt: &Runtime<State>, fi: usize) -> Option<u64> {
    versions(rt).into_iter().find(|(k, _)| *k == body(fi)).expect("the file is open").1
}

/// `versions` of every file but `fi`.
fn others(rt: &Runtime<State>, fi: usize) -> Vec<(String, Option<u64>)> {
    let mut all = versions(rt);
    all.retain(|(k, _)| *k != body(fi));
    assert!(all.len() > 3 && all.iter().all(|(_, v)| v.is_some()), "the other files are kept: {all:?}");
    all
}

/// Everything the files' lines show and where.
fn drawn(rt: &Runtime<State>) -> Vec<String> {
    rt.elements()
        .iter()
        .filter(|e| !e.exiting && e.path.contains("%2Fbody"))
        .map(|e| {
            let size = e.text_style.as_ref().map(|t| t.size);
            format!("{} {:?} {:?} {:?} {:?} {:?} {size:?}", e.path, e.text, e.label, e.target, e.fill, e.text_color)
        })
        .collect()
}

/// What shows is what building every line from scratch gives.
fn fresh(rt: &mut Runtime<State>, what: &str) {
    settle(rt);
    let (kept, before) = (drawn(rt), versions(rt));
    // Rune builds every memo again when the system appearance changes. Slice has its own theme.
    rt.set_system_dark(false);
    settle(rt);
    assert!(versions(rt).iter().zip(&before).all(|(a, b)| a.1.is_none() || a != b));
    let built = drawn(rt);
    let stale = kept.iter().zip(&built).find(|(a, b)| a != b);
    assert!(kept == built, "{what}: the lines were stale: {stale:?}");
    rt.set_system_dark(true);
    settle(rt);
    let warnings = rune::memo::region_warnings();
    assert!(warnings.is_empty(), "{what}: {warnings:?}");
}

/// `step` changes the lines of file `fi`, and what shows then is up to date.
fn updates(rt: &mut Runtime<State>, fi: usize, what: &str, step: impl FnOnce(&mut Runtime<State>)) {
    let (kept, before) = (version(rt, fi).expect("the file is kept"), drawn(rt));
    step(rt);
    settle(rt);
    assert!(before != drawn(rt), "{what}: shows");
    assert_ne!(version(rt, fi), Some(kept), "{what}: builds the lines again");
    fresh(rt, what);
}

fn shows(rt: &Runtime<State>, text: &str) -> bool {
    rt.elements().iter().any(|e| !e.exiting && e.path.contains("%2Fbody") && e.text.as_deref() == Some(text))
}

/// The middle of a line's gutter, which must be on screen.
fn at(rt: &Runtime<State>, fi: usize, side: Side, line: u32) -> (f32, f32) {
    let key = gutter_key(fi, side, line);
    let e = rt.elements().into_iter().find(|e| !e.exiting && e.key.as_deref() == Some(&key));
    let [x, y, w, h] = e.unwrap_or_else(|| panic!("no {key}")).rect;
    (x + w / 2.0, y + h / 2.0)
}

fn hover(rt: &mut Runtime<State>, fi: usize, side: Side, line: u32) {
    let (x, y) = at(rt, fi, side, line);
    rt.pointer_move(x, y);
    settle(rt);
}

fn press(rt: &mut Runtime<State>, fi: usize, side: Side, line: u32) {
    let (x, y) = at(rt, fi, side, line);
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
}

fn release(rt: &mut Runtime<State>) {
    let (x, y) = rt.pointer().unwrap();
    rt.pointer_up(x, y);
    settle(rt);
}

fn escape(rt: &mut Runtime<State>) {
    let mods = Mods::default();
    rt.physical_input(PhysicalInput::Key { key: PhysicalKeyCode::Escape, mods, pressed: true, repeat: false, text: None, consumed_mods: mods });
}

/// The gutters that match, in order (`review/f0/a19`).
fn gutters(rt: &Runtime<State>, mut test: impl FnMut(&rune::ElementInfo) -> bool) -> Vec<String> {
    let of = |e: &rune::ElementInfo| {
        let key = e.path.split('/').rev().filter_map(|p| p.strip_prefix("#!")).find(|p| p.starts_with("review%2Ff"))?;
        Some(key.replace("%2F", "/"))
    };
    let mut all: Vec<_> = rt.elements().iter().filter(|e| !e.exiting && e.path.contains("%2Fbody") && test(e)).filter_map(of).collect();
    all.dedup();
    all
}

/// The line numbers drawn selected.
fn tinted(rt: &Runtime<State>) -> Vec<String> {
    let fg = crate::theme::colors().fg;
    gutters(rt, |e| e.text_color == Some(fg) && e.text.as_ref().is_some_and(|t| t.parse::<u32>().is_ok()))
}

/// The line numbers showing "+".
fn plus(rt: &Runtime<State>) -> Vec<String> {
    let m = crate::theme::colors();
    gutters(rt, |e| e.fill == m.fg && e.rect[2] == 16.0 && e.rect[3] == 16.0)
}

fn keys(fi: usize, lines: std::ops::RangeInclusive<u32>) -> Vec<String> {
    lines.map(|l| gutter_key(fi, Side::Additions, l)).collect()
}

/// The open composer: its file, its lines and its text.
fn composer(rt: &Runtime<State>) -> Option<(&str, u32, u32, &str)> {
    let ui = &rt.state.review_ui.chapters;
    assert_eq!(rt.find(LINE_COMPOSER).is_some(), ui.draft.is_some(), "the composer shows while it is open");
    ui.draft.as_ref().map(|d| (d.file.as_str(), d.start, d.end, ui.draft_text.text.as_str()))
}

fn press_text(rt: &mut Runtime<State>, text: &str) {
    let e = rt.elements().into_iter().find(|e| !e.exiting && e.path.contains("review%2Fcomposer") && e.text.as_deref() == Some(text));
    let [x, y, w, h] = e.unwrap_or_else(|| panic!("no {text}")).rect;
    rt.pointer_move(x + w / 2.0, y + h / 2.0);
    rt.pointer_down(x + w / 2.0, y + h / 2.0);
    release(rt);
}

#[test]
fn typing_a_comment_builds_only_its_file() {
    let mut rt = full_diff(false);
    rt.click(&gutter_key(SERVICE, Side::Additions, 19));
    settle(&mut rt);
    let kept = others(&rt, SERVICE);
    for (c, so_far) in [("a", "a"), ("b", "ab"), ("c", "abc")] {
        type_text(&mut rt, c);
        assert_eq!(others(&rt, SERVICE), kept, "no other line is built again");
        assert_eq!(composer(&rt), Some((mg::SERVICE, 19, 19, so_far)));
        assert!(shows(&rt, so_far), "the composer shows {so_far}");
    }
    let before = drawn(&rt);
    press_text(&mut rt, "Blocking");
    assert_eq!(rt.state.review_ui.chapters.draft_severity, Severity::Blocking);
    assert!(before != drawn(&rt), "the severity shows");
    assert_eq!(others(&rt, SERVICE), kept);
    fresh(&mut rt, "typing");
}

#[test]
fn a_drag_down_the_line_numbers_shows_as_it_goes() {
    let mut rt = full_diff(false);
    let kept = others(&rt, SERVICE);
    press(&mut rt, SERVICE, Side::Additions, 18);
    settle(&mut rt);
    assert_eq!(tinted(&rt), keys(SERVICE, 18..=18));
    for to in [19, 20, 19] {
        hover(&mut rt, SERVICE, Side::Additions, to);
        assert_eq!(tinted(&rt), keys(SERVICE, 18..=to));
        assert_eq!(others(&rt, SERVICE), kept);
        fresh(&mut rt, "dragging");
    }
    escape(&mut rt);
    settle(&mut rt);
    assert_eq!((tinted(&rt), composer(&rt)), (vec![], None), "Escape drops the range");
    fresh(&mut rt, "Escape");
    release(&mut rt);

    // Let go: the composer opens on the range, and Cancel clears it.
    press(&mut rt, SERVICE, Side::Additions, 18);
    hover(&mut rt, SERVICE, Side::Additions, 20);
    release(&mut rt);
    assert!(rt.state.diff_ui.drag.is_none());
    assert_eq!(composer(&rt), Some((mg::SERVICE, 18, 20, "")));
    assert_eq!(tinted(&rt), keys(SERVICE, 18..=20));
    fresh(&mut rt, "a range");
    rt.click("review/composer/cancel");
    settle(&mut rt);
    assert_eq!((tinted(&rt), composer(&rt)), (vec![], None));
    fresh(&mut rt, "Cancel");
}

#[test]
fn a_drag_in_another_file_clears_the_first() {
    let mut rt = full_diff(false);
    // Set without the pointer, whose "+" on the pressed line would build that file anyway.
    let (add, del) = (Side::Additions, Side::Deletions);
    let steps = [
        (SERVICE, mg::SERVICE, add, 18, 20, keys(SERVICE, 18..=20)),
        (SERVICE, mg::SERVICE, add, 19, 20, keys(SERVICE, 19..=20)),
        (MIGRATION, mg::MIGRATION, add, 3, 5, keys(MIGRATION, 3..=5)),
        (SERVICE, mg::SERVICE, add, 2, 2, keys(SERVICE, 2..=2)),
        (SERVICE, mg::SERVICE, del, 2, 2, vec![gutter_key(SERVICE, del, 2)]),
    ];
    for (fi, path, side, anchor, head, tint) in steps {
        let kept = others(&rt, fi);
        rt.update(|s, _| s.diff_ui.drag = Some(Sel { scope: format!("review/{path}"), side, anchor, head }));
        settle(&mut rt);
        assert_eq!((tinted(&rt), plus(&rt)), (tint, vec![]));
        // The file the last drag was in is built again too.
        assert!(others(&rt, fi).iter().zip(&kept).filter(|(a, b)| a != b).count() <= 1);
        fresh(&mut rt, "another drag");
    }
    rt.update(|s, _| s.diff_ui.drag = None);
    settle(&mut rt);
    assert_eq!(tinted(&rt), Vec::<String>::new());

    // With the pointer, from a file with the composer to one without.
    press(&mut rt, MIGRATION, add, 3);
    hover(&mut rt, MIGRATION, add, 5);
    release(&mut rt);
    assert_eq!(composer(&rt), Some((mg::MIGRATION, 3, 5, "")));
    press(&mut rt, SERVICE, add, 18);
    hover(&mut rt, SERVICE, add, 19);
    release(&mut rt);
    assert_eq!(composer(&rt), Some((mg::SERVICE, 18, 19, "")));
    assert_eq!(tinted(&rt), keys(SERVICE, 18..=19));
    fresh(&mut rt, "the composer in the first file");
}

#[test]
fn a_line_number_in_a_kept_file_opens_extends_and_cancels() {
    let mut rt = full_diff(false);
    assert!(version(&rt, CLIENT).is_some());
    rt.click(&gutter_key(CLIENT, Side::Additions, 30));
    settle(&mut rt);
    assert_eq!(composer(&rt), Some((mg::CLIENT, 30, 30, "")));
    assert_eq!(tinted(&rt), keys(CLIENT, 30..=30));
    fresh(&mut rt, "a click");

    let shift = |on| PhysicalInput::Modifiers(Mods { shift: on, ..Mods::default() });
    rt.physical_input(shift(true));
    rt.click(&gutter_key(CLIENT, Side::Additions, 33));
    rt.physical_input(shift(false));
    settle(&mut rt);
    assert_eq!(composer(&rt), Some((mg::CLIENT, 30, 33, "")));
    assert_eq!(tinted(&rt), keys(CLIENT, 30..=33));
    fresh(&mut rt, "a Shift-click");

    rt.click("review/composer/cancel");
    settle(&mut rt);
    assert_eq!((tinted(&rt), composer(&rt)), (vec![], None));
    assert!(version(&rt, CLIENT).is_some(), "the file is kept again");
    fresh(&mut rt, "Cancel");
}

#[test]
fn moving_the_composer_updates_both_files() {
    let mut rt = full_diff(false);
    rt.click(&gutter_key(SERVICE, Side::Additions, 19));
    settle(&mut rt);
    type_text(&mut rt, "first");
    rt.click(&gutter_key(MIGRATION, Side::Additions, 6));
    settle(&mut rt);
    assert_eq!(composer(&rt), Some((mg::MIGRATION, 6, 6, "")));
    assert_eq!(tinted(&rt), keys(MIGRATION, 6..=6));
    assert!(!shows(&rt, "first"), "the composer left the first file");
    assert!(version(&rt, SERVICE).is_some() && version(&rt, MIGRATION).is_none());
    fresh(&mut rt, "the second file");
    type_text(&mut rt, "second");
    assert!(shows(&rt, "second"));

    rt.click(&gutter_key(SERVICE, Side::Additions, 19));
    settle(&mut rt);
    assert_eq!(composer(&rt), Some((mg::SERVICE, 19, 19, "first")), "what it held comes back");
    assert_eq!(tinted(&rt), keys(SERVICE, 19..=19));
    assert!(shows(&rt, "first") && !shows(&rt, "second"));
    fresh(&mut rt, "back in the first");
}

#[test]
fn gaps_theme_whitespace_and_mode_update_the_lines() {
    let mut rt = full_diff(false);
    let kept = others(&rt, CLIENT);
    updates(&mut rt, CLIENT, "expanding a gap", |rt| rt.click("review/f1/gap0/up"));
    updates(&mut rt, CLIENT, "expanding it all", |rt| rt.click("review/f1/gap0/all"));
    assert_eq!(others(&rt, CLIENT), kept, "a gap opens in one file");
    updates(&mut rt, CLIENT, "split", |rt| rt.update(|s, _| s.diff_mode = DiffMode::Split));
    updates(&mut rt, CLIENT, "unified", |rt| rt.update(|s, _| s.diff_mode = DiffMode::Unified));
    updates(&mut rt, CLIENT, "theme", |rt| rt.update(|s, _| s.settings.theme_id = "slice-light".into()));
    updates(&mut rt, CLIENT, "whitespace", |rt| rt.update(|s, _| s.settings.show_whitespace = true));

    // Code colours are spans, which `drawn` can't see: a theme that changes only those.
    let kept = version(&rt, CLIENT);
    let mut theme = rt.state.settings.theme().clone();
    theme.id = "mine".into();
    theme.palette.code.keyword = theme.palette.code.string;
    rt.update(|s, _| {
        s.settings.custom_themes.push(theme);
        s.settings.theme_id = "mine".into();
    });
    settle(&mut rt);
    assert_ne!(version(&rt, CLIENT), kept, "code colours");
}

#[test]
fn new_patches_and_a_new_order_reach_the_lines() {
    let mut rt = full_diff(false);
    fn files(s: &mut State) -> &mut Vec<crate::state::FileDiff> {
        &mut s.review.as_mut().unwrap().files
    }
    updates(&mut rt, MIGRATION, "a new patch", |rt| {
        rt.update(|s, _| {
            let f = &mut files(s)[MIGRATION];
            f.unified = f.unified.replace("DROP TABLE refunds;", "DROP TABLE old_refunds;");
        });
    });
    updates(&mut rt, MIGRATION, "a new order", |rt| rt.update(|s, _| files(s).swap(MIGRATION, BACKFILL)));
    rt.click(&gutter_key(MIGRATION, Side::Additions, 6));
    settle(&mut rt);
    assert_eq!(composer(&rt), Some((mg::BACKFILL, 6, 6, "")));
    rt.click("review/composer/cancel");
    settle(&mut rt);

    // The same patch at two paths: only where a click goes tells the lines apart.
    rt.update(|s, _| {
        let f = files(s);
        f[MIGRATION].unified = f[BACKFILL].unified.clone();
    });
    settle(&mut rt);
    rt.update(|s, _| files(s).swap(MIGRATION, BACKFILL));
    settle(&mut rt);
    rt.click(&gutter_key(MIGRATION, Side::Additions, 6));
    settle(&mut rt);
    assert_eq!(composer(&rt), Some((mg::MIGRATION, 6, 6, "")));
    fresh(&mut rt, "the same patch at another path");
}

#[test]
fn plus_follows_the_pointer_across_files() {
    let mut rt = full_diff(false);
    assert_eq!(plus(&rt), Vec::<String>::new());
    let kept = others(&rt, SERVICE);
    // Old line 2 and new line 2 are one above the other.
    for (side, line) in [(Side::Additions, 18), (Side::Additions, 19), (Side::Deletions, 2), (Side::Additions, 2)] {
        hover(&mut rt, SERVICE, side, line);
        assert_eq!(plus(&rt), [gutter_key(SERVICE, side, line)]);
        assert_eq!(others(&rt, SERVICE), kept, "only the file under the pointer is built");
        fresh(&mut rt, "hovering");
    }
    hover(&mut rt, MIGRATION, Side::Additions, 3);
    assert_eq!(plus(&rt), keys(MIGRATION, 3..=3), "it left the first file");
    fresh(&mut rt, "hovering another file");
    rt.pointer_move(4.0, 4.0);
    settle(&mut rt);
    assert_eq!(plus(&rt), Vec::<String>::new());
    fresh(&mut rt, "off the lines");
}

#[test]
fn a_saved_comment_shows_every_change() {
    let mut rt = full_diff(false);
    rt.click(&gutter_key(MIGRATION, Side::Additions, 6));
    settle(&mut rt);
    type_text(&mut rt, "Keep it");
    rt.click("review/composer/save");
    settle(&mut rt);
    assert_eq!(composer(&rt), None);
    let id = rt.state.review.as_ref().unwrap().line_comments[0].id;
    let card = format!("review/lc/{id}");
    assert!(rt.find(&card).is_some() && shows(&rt, "Keep it"));
    fresh(&mut rt, "a new comment");

    rt.click(&format!("{card}/edit"));
    settle(&mut rt);
    assert_eq!(composer(&rt), Some((mg::MIGRATION, 6, 6, "Keep it")));
    assert!(rt.find(&card).is_none(), "the editor stands in for the card");
    rt.update(|s, _| s.review_ui.chapters.draft_text = rune::TextEdit::new("Keep the table"));
    press_text(&mut rt, "Blocking");
    rt.click("review/composer/save");
    settle(&mut rt);
    assert!(shows(&rt, "Keep the table") && shows(&rt, "Blocking") && !shows(&rt, "Keep it"));
    fresh(&mut rt, "an edit");

    // Changed without the composer, as when a saved review comes back.
    rt.update(|s, _| {
        let c = &mut s.review.as_mut().unwrap().line_comments[0];
        (c.text, c.severity) = ("Drop it later".into(), Severity::Nit);
    });
    settle(&mut rt);
    assert!(shows(&rt, "Drop it later") && !shows(&rt, "Blocking"));
    fresh(&mut rt, "a change from elsewhere");

    rt.click(&format!("{card}/delete"));
    settle(&mut rt);
    assert!(rt.find(&card).is_none() && !shows(&rt, "Drop it later"));
    fresh(&mut rt, "Delete");

    let comment = |file: &str, line| LineComment {
        id: 9900,
        file: file.into(),
        side: Side::Additions,
        start: line,
        end: line,
        text: "From disk".into(),
        severity: Severity::default(),
        from_last_round: false,
    };
    for (file, line, what) in [(mg::SERVICE, 19, "on a line"), (mg::SERVICE, 900, "outside the diff")] {
        rt.update(|s, _| s.review.as_mut().unwrap().line_comments = vec![comment(file, line)]);
        settle(&mut rt);
        assert!(shows(&rt, "From disk"), "{what}");
        fresh(&mut rt, what);
    }
}

#[test]
fn a_carried_comment_settles_on_its_line() {
    let mut rt = full_diff(true);
    let card = |id: u32| format!("review/carry/{id}/inline");
    for (id, answer) in [(9002, "resolve"), (9001, "keep")] {
        assert!(rt.find(&card(id)).is_some());
        rt.click(&format!("{}/{answer}", card(id)));
        settle(&mut rt);
        assert!(rt.find(&card(id)).is_none(), "{id}: {answer}");
        fresh(&mut rt, answer);
    }
    assert!(rt.find("review/lc/9001").is_some(), "it still applies: a comment on this review");
    assert!(rt.find("review/lc/9002").is_none());
}

#[test]
fn a_window_narrowed_to_one_column_draws_unified() {
    let mut rt = app();
    rt.update(|s, _| {
        dialogs::ready_1482(s);
        // Carried comments would build the chapter's files every time.
        s.review.as_mut().unwrap().carry_over.clear();
        s.diff_mode = DiffMode::Split;
        s.review_ui.frame.show_steps = Some(true);
        frame::go(s, Stop::Card(1), READ);
    });
    settle(&mut rt);
    let halves = |rt: &Runtime<State>| {
        rt.elements().iter().filter(|e| !e.exiting && e.path.contains("%2Fbody") && e.key.as_deref() == Some("old")).count()
    };
    assert!(halves(&rt) > 0 && versions(&rt).iter().all(|(_, v)| v.is_some()), "two columns: split, and kept");
    rt.set_viewport((960.0, 600.0), 1.0);
    settle(&mut rt);
    assert_eq!(rt.state.diff_mode, DiffMode::Split, "the setting stays");
    assert_eq!(halves(&rt), 0, "one column: unified");
    fresh(&mut rt, "one column");
    rt.set_viewport((1440.0, 900.0), 1.0);
    settle(&mut rt);
    assert!(halves(&rt) > 0, "two columns again: split");
}
