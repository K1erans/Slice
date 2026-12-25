//! The screens a first wiki goes through, with its state set directly: start, outline, progress, and afterwards.

use super::*;
use crate::autowiki::first::Proposed;
use crate::state::SettingsTab;

/// The app with `scene` on screen.
pub(super) fn at(scene: fn(&mut State)) -> Runtime<State> {
    sized(scene, (1440.0, 900.0))
}

pub(super) fn sized(scene: fn(&mut State), size: (f32, f32)) -> Runtime<State> {
    let mut rt = App::new(crate::spec()).headless_runtime(size, Env::new(true, 1.0));
    rt.frame(0.0);
    rt.update(|s, _| scene(s));
    run(&mut rt, 0.3);
    rt
}

pub(super) fn says(rt: &Runtime<State>, words: &str) -> bool {
    rt.elements()
        .iter()
        .any(|e| !e.exiting && e.text.as_deref().is_some_and(|t| t.contains(words)))
}

pub(super) fn click(rt: &mut Runtime<State>, key: &str) {
    assert!(rt.find(key).is_some(), "{key} is on screen");
    rt.click(key);
    run(rt, 0.3);
}

fn outline(rt: &Runtime<State>) -> &Proposed {
    match &rt.state.autowiki.first {
        First::Planned(p) => p,
        _ => panic!("an outline"),
    }
}

fn select_all(rt: &mut Runtime<State>) {
    rt.key(KeyEvent {
        key: Key::Command('a'),
        mods: Mods {
            cmd: true,
            ctrl: true,
            ..Mods::default()
        },
    });
}

/// Where the element is: left, top, width, height.
pub(super) fn rect(rt: &Runtime<State>, key: &str) -> [f32; 4] {
    let e = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(key));
    e.unwrap_or_else(|| panic!("{key} is on screen")).rect
}

fn enabled(rt: &Runtime<State>, key: &str) -> bool {
    let e = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(key));
    e.unwrap_or_else(|| panic!("{key} is on screen")).focusable
}

#[test]
fn only_a_real_repositorys_empty_wiki_offers_to_generate_one() {
    let demo = at(scene_empty);
    assert!(demo.find("autowiki/generate").is_none());
    assert!(demo.find("autowiki/empty-create").is_some());

    let rt = at(setup::scene_start);
    assert!(rt.find("autowiki/generate").is_some());
    assert!(rt.find("autowiki/empty-create").is_some());
    assert!(
        says(&rt, "Claude Code runs on this computer, read-only."),
        "which tool, and where"
    );
    assert!(says(&rt, "It reads the default branch"));
}

#[test]
fn without_a_coding_tool_it_says_so_and_leads_to_settings() {
    let mut rt = at(setup::scene_no_tool);
    assert!(rt.find("autowiki/generate").is_none());
    assert!(says(&rt, "No coding tool is connected"));
    click(&mut rt, "autowiki/generate/settings");
    assert_eq!(rt.state.route, Route::Settings(SettingsTab::Account));
}

#[test]
fn a_wiki_made_by_hand_has_a_quiet_way_in() {
    let mut rt = at(setup::scene_by_hand);
    assert!(rt.find("autowiki/body").is_some(), "its pages come first");
    click(&mut rt, "autowiki/list-foot/open");
    assert!(rt.find("autowiki/generate").is_some());
    assert!(says(&rt, "It never writes over a page you made."));
    click(&mut rt, "autowiki/generate/cancel");
    assert!(rt.find("autowiki/body").is_some());

    let demo = open_on("Home");
    assert!(demo.find("autowiki/list-foot").is_none());
}

#[test]
fn the_outline_counts_what_is_switched_on() {
    let mut rt = at(setup::scene_setup);
    assert!(says(
        &rt,
        "13 pages · about 26 AI jobs · Claude Code on this computer · 12 to 20 minutes"
    ));
    assert!(says(&rt, "Left out: No document or commit describes one."));
    click(&mut rt, "autowiki/setup/row/14/on");
    assert!(says(&rt, "14 pages · about 28 AI jobs"));
    assert!(
        says(&rt, "What known problems exist"),
        "it says what it would answer now"
    );
    for i in 0..15 {
        if outline(&rt).rows[i].on {
            click(&mut rt, &format!("autowiki/setup/row/{i}/on"));
        }
    }
    assert!(says(&rt, "0 pages"));
    assert!(says(&rt, "Switch on at least one page."));
    assert!(!enabled(&rt, "autowiki/setup/generate"));
}

#[test]
fn a_rows_name_and_questions_change_in_place() {
    let mut rt = at(setup::scene_setup);
    click(&mut rt, "autowiki/setup/row/4/edit");
    select_all(&mut rt);
    type_text(&mut rt, "  Refunds   and credits ");
    rt.click("autowiki/setup/edit/questions");
    run(&mut rt, 0.1);
    select_all(&mut rt);
    type_text(
        &mut rt,
        "\n  What is a credit? \n\n \t\nWhat is a refund?\n",
    );
    click(&mut rt, "autowiki/setup/edit/done");
    let plan = &outline(&rt).rows[4].plan;
    assert_eq!(plan.title, "Refunds and credits");
    assert_eq!(plan.questions, ["What is a credit?", "What is a refund?"]);
    assert!(rt.find("autowiki/setup/edit").is_none());

    // Esc leaves the row, and the outline, as they were.
    click(&mut rt, "autowiki/setup/row/4/edit");
    type_text(&mut rt, "Something else");
    press(&mut rt, Key::Escape);
    assert!(rt.find("autowiki/setup/edit").is_none());
    assert_eq!(outline(&rt).rows[4].plan.title, "Refunds and credits");
}

#[test]
fn a_row_without_a_question_stays_open_and_says_why() {
    let mut rt = at(setup::scene_setup);
    click(&mut rt, "autowiki/setup/row/0/edit");
    rt.update(|s, _| s.autowiki_ui.row_edit.as_mut().unwrap().questions = TextEdit::new(" \n\n"));
    for key in [
        "autowiki/setup/edit/done",
        "autowiki/setup/generate",
        "autowiki/setup/row/3/edit",
    ] {
        click(&mut rt, key);
        assert_eq!(
            rt.state.autowiki_ui.row_edit.as_ref().map(|e| e.row),
            Some(0),
            "{key}"
        );
        assert!(says(&rt, "A page needs at least one question."));
    }
    assert_eq!(
        outline(&rt).rows[0].plan.questions.len(),
        2,
        "the outline keeps the old ones"
    );
}

#[test]
fn generate_uses_what_is_typed_in_the_open_row() {
    let mut rt = at(setup::scene_setup_problem);
    assert!(
        rt.find("autowiki/setup/row/7/problem").is_some(),
        "two pages share a name"
    );
    assert!(!enabled(&rt, "autowiki/setup/generate"));
    click(&mut rt, "autowiki/setup/row/7/edit");
    select_all(&mut rt);
    type_text(&mut rt, "Webhooks");
    click(&mut rt, "autowiki/setup/generate");
    assert_eq!(outline(&rt).rows[7].plan.title, "Webhooks");
    assert!(rt.find("autowiki/setup/row/7/problem").is_none());
    assert!(rt.state.autowiki_ui.row_edit.is_none());
}

#[test]
fn a_long_outline_scrolls_between_its_header_and_its_button() {
    let rt = sized(
        |s| {
            setup::scene_setup(s);
            if let First::Planned(p) = &mut s.autowiki.first {
                let rows = p.rows.clone();
                p.rows = rows.iter().cycle().take(60).cloned().collect();
                p.rows[0].plan.title = "A very long page name ".repeat(20);
                p.rows[0].plan.questions = vec!["Why? ".repeat(200)];
            }
        },
        (960.0, 600.0),
    );
    let button = rect(&rt, "autowiki/setup/generate");
    assert!(button[1] + button[3] <= 600.0, "{button:?}");
    let size = rect(&rt, "autowiki/setup/size");
    assert!(size[1] >= 0.0 && size[1] < 200.0, "{size:?}");
}

#[test]
fn cancelling_the_outline_leaves_an_empty_wiki() {
    for scene in [
        setup::scene_setup,
        setup::scene_no_plan,
        setup::scene_planning,
    ] {
        let mut rt = at(scene);
        let key = ["autowiki/setup/cancel", "autowiki/plan/cancel"]
            .into_iter()
            .find(|k| rt.find(k).is_some());
        click(&mut rt, key.expect("a way out"));
        assert!(rt.find("autowiki/empty-create").is_some());
    }
}

#[test]
fn a_failed_outline_says_why() {
    let rt = at(setup::scene_no_plan);
    assert!(says(
        &rt,
        "Claude Code is busy or over its usage limit. Try again later."
    ));
    assert!(rt.find("autowiki/plan/again").is_some());
}

#[test]
fn finished_pages_can_be_read_while_the_rest_are_written() {
    let mut rt = at(progress::scene_writing);
    assert!(says(&rt, "Writing 6 of 13"));
    assert!(
        says(&rt, "Reading src/idempotency/store.ts"),
        "what the job does now"
    );
    let refunds = page_id(&rt.state, "Refunds");
    click(&mut rt, &format!("autowiki/run/page/{refunds}"));
    assert!(rt.find("autowiki/body").is_some());
    assert!(says(&rt, "Writing 6 of 13"), "the strip stays");
    assert!(rt.find("autowiki/strip/stop").is_some());
    click(&mut rt, "autowiki/strip/open");
    assert!(rt.find("autowiki/run/pages").is_some());
}

#[test]
fn progress_shows_by_itself_until_there_is_a_page() {
    let mut rt = at(progress::scene_writing_first);
    rt.update(|s, _| s.autowiki_ui.mode = Mode::Read);
    run(&mut rt, 0.1);
    assert!(rt.find("autowiki/run/pages").is_some());
}

#[test]
fn a_paused_run_says_why_and_what_failed() {
    let rt = at(progress::scene_paused);
    assert!(says(&rt, "Paused at 5 of 13 pages"));
    assert!(says(
        &rt,
        "Claude Code is busy or over its usage limit. Try again later."
    ));
    assert!(says(
        &rt,
        "Claude Code did not return a usable answer."
    ));
    for key in [
        "autowiki/run/resume",
        "autowiki/run/dismiss",
        "autowiki/strip/resume",
    ] {
        assert!(rt.find(key).is_some(), "{key}");
    }
}

#[test]
fn a_run_in_another_window_has_nothing_to_press() {
    let rt = at(progress::scene_elsewhere);
    assert!(says(&rt, "Another Slice window is writing this wiki."));
    for key in [
        "autowiki/run/resume",
        "autowiki/run/stop",
        "autowiki/run/dismiss",
        "autowiki/strip/stop",
    ] {
        assert!(rt.find(key).is_none(), "{key}");
    }
}

#[test]
fn what_the_checks_removed_stays_within_reach() {
    let mut rt = at(progress::scene_finished);
    click(&mut rt, "autowiki/run/close");
    assert!(rt.find("autowiki/body").is_some());
    click(&mut rt, "autowiki/list-foot/open");
    assert!(says(
        &rt,
        "The worker retries five times because the ledger is usually back within a minute."
    ));
    assert!(says(&rt, "Now reads: The worker retries five times."));
    assert!(says(&rt, "The lines it cited don't exist."));
    assert!(says(&rt, "Reason checks"), "and what it used");
}

#[test]
fn once_every_generated_page_is_deleted_a_wiki_can_be_generated_again() {
    let mut rt = at(progress::scene_finished);
    rt.update(|s, _| s.autowiki.pages.clear());
    run(&mut rt, 0.1);
    assert!(rt.find("autowiki/generate").is_some());
    assert!(rt.find("autowiki/run").is_none());

    // The same beside pages a person made.
    let mut rt = at(progress::scene_finished);
    rt.update(|s, _| s.autowiki.pages = crate::mock_autowiki::pages(now()));
    run(&mut rt, 0.1);
    assert!(says(&rt, "Generate a wiki…") && !says(&rt, "How this wiki was written"));
    assert!(rt.find("autowiki/generate").is_some());
}

#[test]
fn letters_act_only_on_a_page_that_is_on_screen() {
    for scene in [progress::scene_writing, setup::scene_setup_edit] {
        let mut rt = at(scene);
        rt.update(|s, _| s.autowiki_ui.row_edit = None);
        for key in ["e", "h"] {
            press(&mut rt, Key::Text(key.into()));
            assert!(rt.state.autowiki_ui.editor.is_none(), "{key}");
            assert_eq!(rt.state.autowiki_ui.mode, Mode::Run, "{key}");
        }
    }
    // A run nobody has a record of shows the page, whatever was asked for.
    let mut rt = at(progress::scene_finished);
    rt.update(|s, _| s.autowiki_ui.last_run = Some(None));
    run(&mut rt, 0.1);
    assert!(rt.find("autowiki/body").is_some());
    press(&mut rt, Key::Text("e".into()));
    assert!(rt.state.autowiki_ui.editor.is_some());
}

#[test]
fn a_name_of_34_characters_shows_in_full() {
    const NAME: &str = "Webhooks and delivery to merchants";
    assert_eq!(NAME.len(), 34);
    for size in [(1440.0, 900.0), (1180.0, 700.0), (960.0, 600.0)] {
        let rt = sized(
            |s| {
                setup::scene_setup(s);
                if let First::Planned(p) = &mut s.autowiki.first {
                    p.rows[1].plan.title = NAME.into();
                }
            },
            size,
        );
        let all = rt.elements();
        let name = all.iter().find(|e| e.text.as_deref() == Some(NAME));
        assert!(!name.unwrap().text_cut, "{size:?}: {:?}", name.unwrap().rect);
    }
}
