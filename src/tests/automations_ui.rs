//! The Automations page headless: where it is reached from, the rule editor (create, validate, edit), the on / off
//! switch, Delete's confirmation, the sensitive paths, the live preview and the run log. Tests that need a
//! connected inbox run on the fixture rig (PR #42, label `backend`).
//!
//! Pending merge: the editor builds rules with `store::new_rule` and previews them with `eval::evaluate` (lane
//! model), so the tests that open it fail on the checkpoint stubs.
use super::*;
use crate::automations::{Action, Condition, Event, Job, engine};

/// Declares a test running `body` on the fixture checkout opened locally (no remote variant: the page is the same).
macro_rules! local {
    ($name:ident, $body:expr) => {
        #[test]
        fn $name() {
            super::variant(module_path!(), stringify!($name), false, $body);
        }
    };
}

fn click(rt: &mut Runtime<State>, key: &str) {
    assert!(rt.find(key).is_some(), "{key} is on screen");
    rt.click(key);
    run(rt, 0.15);
}

fn shows(rt: &Runtime<State>, label: &str) -> bool {
    rt.elements()
        .iter()
        .any(|e| !e.exiting && e.text.as_deref().is_some_and(|t| t.contains(label)))
}

/// Connects the fixture inbox and opens Automations from its collaboration row.
fn open(opened: Opened) -> Runtime<State> {
    let mut rt = opened.rt;
    connect(&mut rt);
    click(&mut rt, "sidebar/automations");
    assert_eq!(rt.state.route, Route::Automations);
    rt
}

fn rules(rt: &Runtime<State>) -> Vec<crate::automations::Rule> {
    engine::rules(&rt.state).rules.clone()
}

/// Picks option `id` of the editor's select `key`.
fn choose(rt: &mut Runtime<State>, key: &str, id: &str) {
    click(rt, &format!("{key}-trigger"));
    click(rt, &format!("{key}-option-{id}"));
}

/// Adds the item `slug` from the editor's add menu `menu` ("condition" or "action").
fn add(rt: &mut Runtime<State>, menu: &str, slug: &str) {
    let key = format!("automations/editor/add-{menu}");
    click(rt, &format!("{key}-trigger"));
    click(rt, &format!("{key}/{slug}"));
}

/// Scrolls the editor's rule column by `dy` (positive: down).
fn scroll_rule(rt: &mut Runtime<State>, dy: f32) {
    let (x, y) = rt
        .find("automations/editor/rule")
        .expect("the editor is open");
    rt.wheel(x, y, dy);
    run(rt, 0.4);
}

fn type_into(rt: &mut Runtime<State>, key: &str, text: &str) {
    click(rt, key);
    type_text(rt, text);
}

#[test]
fn without_an_inbox_there_is_no_entry_and_the_page_says_to_connect() {
    let mut rt = app();
    rt.set_viewport((960., 600.), 1.);
    rt.update(|s, _| s.navigate(Route::PullRequests(PrFilter::All)));
    run(&mut rt, 0.2);
    assert!(rt.find("sidebar/prs").is_some());
    assert!(rt.find("sidebar/automations").is_none());
    for layout in [crate::state::Layout::Rail, crate::state::Layout::Tabs] {
        rt.update(move |s, _| s.settings.layout = layout);
        run(&mut rt, 0.1);
        assert!(rt.find("sidebar/automations").is_none(), "{layout:?}");
    }
    rt.update(|s, _| {
        s.settings.layout = crate::state::Layout::Sidebar;
        s.navigate(Route::Automations);
    });
    run(&mut rt, 0.1);
    assert!(rt.find("automations/disconnected").is_some());
    click(&mut rt, "automations/open-prs");
    assert_eq!(rt.state.route, Route::PullRequests(PrFilter::All));
}

#[test]
fn the_run_log_shows_newest_first_with_every_outcome() {
    let mut rt = app();
    rt.set_viewport((1440., 900.), 1.);
    rt.update(|s, _| crate::views::pull_requests::automations::scene_list(s));
    run(&mut rt, 0.2);
    let y =
        |rt: &Runtime<State>, id: u64| rt.find(&format!("automations/log/{id}")).expect("logged").1;
    for id in 1..6 {
        assert!(y(&rt, id + 1) < y(&rt, id), "entry {} above {id}", id + 1);
    }
    for label in [
        "3 findings",
        "Failed · Claude Code",
        "Cancelled · New commits",
        "Skipped · An earlier",
    ] {
        assert!(shows(&rt, label), "{label}");
    }
    assert!(shows(&rt, "#1482"));
    assert!(shows(&rt, "9f3c2a1"));
    assert!(shows(&rt, "Label backend"), "the matched conditions");
}

local!(entry_points_show_only_while_connected, |opened| {
    let mut rt = opened.rt;
    run(&mut rt, 0.2);
    assert!(
        rt.find("sidebar/automations").is_none(),
        "hidden before connecting"
    );
    let mut rt = open(Opened {
        rt,
        back: opened.back,
    });
    assert!(rt.find("automations/rules/empty").is_some());
    assert!(rt.find("automations/log/empty").is_some());
    assert!(
        shows(&rt, "test/project"),
        "the header names the repository"
    );
    click(&mut rt, "sidebar/prs");
    assert_eq!(rt.state.route, Route::PullRequests(PrFilter::All));
    assert!(rt.find("prs/live").is_some());
    click(&mut rt, "prs/disconnect");
    settle(&mut rt);
    assert!(
        rt.find("sidebar/automations").is_none(),
        "hidden once disconnected"
    );
});

local!(
    a_rule_built_in_the_editor_saves_off_toggles_edits_and_deletes,
    |opened| {
        let mut rt = open(opened);
        click(&mut rt, "automations/new");
        assert!(rt.find("automations/editor/name").is_some());
        type_into(&mut rt, "automations/editor/name", "Backend guide");
        choose(&mut rt, "automations/editor/when", "2");
        add(&mut rt, "condition", "author");
        add(&mut rt, "condition", "label");
        type_into(&mut rt, "automations/editor/condition/1/input", "backend");
        scroll_rule(&mut rt, 2000.0);
        add(&mut rt, "action", "ai");
        scroll_rule(&mut rt, 2000.0);
        choose(&mut rt, "automations/editor/action/1/engine", "claude");
        choose(&mut rt, "automations/editor/action/1/effort", "high");
        click(&mut rt, "automations/editor/confirm");
        assert!(
            rt.find("automations/editor/name").is_none(),
            "saved and closed"
        );
        let saved = rules(&rt);
        assert_eq!(saved.len(), 1);
        let rule = saved[0].clone();
        assert_eq!(rule.name, "Backend guide");
        assert!(!rule.enabled, "new rules start off");
        assert_eq!(rule.when, Event::ReviewRequested);
        assert_eq!(
            rule.conditions,
            vec![
                Condition::Author(crate::automations::Authors::Me),
                Condition::Label("backend".into())
            ]
        );
        assert_eq!(rule.actions.len(), 2);
        let Action::Run {
            job: Job::AiReview,
            engine: Some(e),
        } = &rule.actions[1]
        else {
            panic!("{:?}", rule.actions)
        };
        assert_eq!(
            (e.harness, e.model.as_deref(), e.effort.as_deref()),
            (slice_core::harness::Harness::Claude, None, Some("high"))
        );
        let row = format!("automations/rule/{}", rule.id);
        assert!(shows(&rt, "Backend guide"));
        assert!(shows(
            &rt,
            "When my review requested · If author is you, label backend"
        ));
        assert!(shows(&rt, "Off"));

        click(&mut rt, &format!("{row}/switch"));
        assert!(rules(&rt)[0].enabled);
        click(&mut rt, &format!("{row}/switch"));
        assert!(!rules(&rt)[0].enabled);

        click(&mut rt, &format!("{row}/edit"));
        assert!(shows(&rt, "Edit automation"));
        type_into(&mut rt, "automations/editor/name", " v2");
        scroll_rule(&mut rt, 2000.0);
        click(&mut rt, "automations/editor/action/1/up");
        click(&mut rt, "automations/editor/confirm");
        let edited = rules(&rt);
        assert_eq!(edited.len(), 1, "edited in place");
        assert_eq!(edited[0].id, rule.id, "the id survives an edit");
        assert_eq!(edited[0].name, "Backend guide v2");
        assert!(
            matches!(
                edited[0].actions[0],
                Action::Run {
                    job: Job::AiReview,
                    ..
                }
            ),
            "moved up"
        );

        click(&mut rt, &format!("{row}/delete"));
        assert!(shows(&rt, "Delete automation?"));
        click(&mut rt, "automations/delete/cancel");
        assert_eq!(rules(&rt).len(), 1, "cancel keeps it");
        click(&mut rt, &format!("{row}/delete"));
        click(&mut rt, "automations/delete/confirm");
        assert!(rules(&rt).is_empty());
        assert!(rt.find("automations/rules/empty").is_some());
    }
);

local!(
    an_incomplete_rule_keeps_the_editor_open_with_the_reason,
    |opened| {
        let mut rt = open(opened);
        click(&mut rt, "automations/new");
        click(&mut rt, "automations/editor/confirm");
        assert!(shows(&rt, "Name the automation."));
        type_into(&mut rt, "automations/editor/name", "Send it");
        click(&mut rt, "automations/editor/action/0/remove");
        click(&mut rt, "automations/editor/confirm");
        assert!(shows(&rt, "Add at least one action."));
        rt.update(|s, _| s.connectors.list = vec![crate::connectors::Connector::from_template(0)]);
        add(&mut rt, "action", "send");
        click(&mut rt, "automations/editor/confirm");
        assert!(shows(&rt, "Choose a connector to send findings to."));
        assert!(rt.find("automations/editor/name").is_some(), "still open");
        assert!(rules(&rt).is_empty(), "nothing saved");
        let id = rt.state.connectors.list[0].id.clone();
        choose(&mut rt, "automations/editor/action/0/connector", &id);
        assert!(
            rt.find("automations/editor/error").is_none(),
            "a change clears the reason"
        );
        click(&mut rt, "automations/editor/confirm");
        assert_eq!(
            rules(&rt)[0].actions,
            vec![Action::SendFindings { connector: id }]
        );
    }
);

local!(sensitive_paths_save_and_reset, |opened| {
    let mut rt = open(opened);
    let defaults = crate::automations::risk::defaults();
    assert_eq!(engine::rules(&rt.state).sensitive, defaults);
    type_into(&mut rt, "automations/sensitive/input", "\nbilling/**");
    click(&mut rt, "automations/sensitive/save");
    let saved = engine::rules(&rt.state).sensitive.clone();
    assert_eq!(saved.len(), defaults.len() + 1, "{saved:?}");
    assert!(saved.contains(&"billing/**".to_owned()), "{saved:?}");
    click(&mut rt, "automations/sensitive/reset");
    assert_eq!(engine::rules(&rt.state).sensitive, defaults);
    assert!(!shows(&rt, "billing/**"));
});

local!(
    the_preview_lists_the_open_pull_requests_with_their_verdicts,
    |opened| {
        let mut rt = open(opened);
        click(&mut rt, "automations/new");
        assert!(
            rt.find("automations/preview/42").is_some(),
            "PR #42 is previewed"
        );
        add(&mut rt, "condition", "label");
        type_into(&mut rt, "automations/editor/condition/0/input", "backend");
        assert!(shows(&rt, "Matches"));
        assert!(shows(&rt, "Label backend"), "its match line");
        assert!(shows(&rt, "1 of 1 match now"));
        type_into(&mut rt, "automations/editor/condition/0/input", "-api");
        assert!(!shows(&rt, "Matches"), "PR #42 has no label backend-api");
        assert!(shows(&rt, "0 of 1 match now"));
    }
);
