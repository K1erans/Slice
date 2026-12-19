//! Merge rules on the Automations page headless (AM-16, AM-18, AM-19): the list of shared and personal rules, the
//! merge settings and floor in the rule editor, the missing door status warning, saving a personal rule, and the
//! shared save dialog with its diff. The scenes fake a connected repository and answer GitHub with fixed replies.
use super::*;
use crate::automations::engine;
use crate::github::Saved;
use crate::views::pull_requests::automations as page;
use slice_core::rules::{Condition, Method, Mode};

fn open(scene: fn(&mut State)) -> Runtime<State> {
    let mut rt = app();
    rt.set_viewport((1440., 900.), 1.);
    rt.update(move |s, _| scene(s));
    run(&mut rt, 0.3);
    rt
}

fn click(rt: &mut Runtime<State>, key: &str) {
    assert!(rt.find(key).is_some(), "{key} is on screen");
    rt.click(key);
    run(rt, 0.2);
}

fn shows(rt: &Runtime<State>, label: &str) -> bool {
    rt.elements()
        .iter()
        .any(|e| !e.exiting && e.text.as_deref().is_some_and(|t| t.contains(label)))
}

/// What the element keyed `key` shows: its own text, or the first text inside it.
fn text_of(rt: &Runtime<State>, key: &str) -> Option<String> {
    let all = rt.elements();
    let el = all
        .iter()
        .find(|e| !e.exiting && e.key.as_deref() == Some(key))?;
    el.text.clone().or_else(|| {
        all.iter()
            .filter(|e| !e.exiting && e.path.starts_with(&format!("{}/", el.path)))
            .find_map(|e| e.text.clone())
    })
}

fn type_into(rt: &mut Runtime<State>, key: &str, text: &str) {
    click(rt, key);
    type_text(rt, text);
}

fn personal(rt: &Runtime<State>) -> Vec<slice_core::rules::MergeRule> {
    engine::rules(&rt.state).merge.clone()
}

fn editor_open(rt: &Runtime<State>) -> bool {
    rt.find("automations/editor/rule").is_some()
}

/// Waits for the background save to answer.
fn settle_save(rt: &mut Runtime<State>) {
    for _ in 0..50 {
        run(rt, 0.1);
        if rt.find("automations/merge/save/diff").is_none() || shows(rt, "Saving to GitHub") {
            continue;
        }
        if rt.find("automations/merge/save/error").is_some() {
            return;
        }
    }
}

#[test]
fn the_page_lists_shared_rules_then_personal_ones() {
    let rt = open(page::scene_merge_list);
    for key in [
        "automations/merge/shared/0",
        "automations/merge/shared/1",
        "automations/merge/personal/0",
        "automations/rules",
    ] {
        assert!(rt.find(key).is_some(), "{key}");
    }
    let y = |key: &str| rt.find(key).expect("on screen").1;
    assert!(y("automations/merge/shared/1") < y("automations/merge/personal/0"));
    assert!(
        y("automations/merge/personal/0") < y("automations/rules"),
        "merge rules sit above the automations"
    );
    for label in [
        "Backend with review",
        "Shared",
        "Personal",
        "Merges automatically",
        "Ask me",
        "Squash · 1 approval",
    ] {
        assert!(shows(&rt, label), "{label}");
    }
}

#[test]
fn a_missing_file_says_so_and_a_broken_one_shows_its_line() {
    let mut rt = open(page::scene_merge_list);
    rt.update(|s, _| {
        s.github.live.as_mut().unwrap().merge.file = Some(slice_core::rules::RulesFile::Missing)
    });
    run(&mut rt, 0.1);
    assert!(shows(&rt, "No shared merge rules yet"));
    assert!(rt.find("automations/merge/shared/0").is_none());
    rt.update(|s, _| {
        let yaml =
            "version: 1\nrules:\n  - name: x\n    mode: ask\n    approvals: 1\n    whne: {}\n";
        let error = slice_core::rules::parse(yaml, Default::default()).unwrap_err();
        s.github.live.as_mut().unwrap().merge.file =
            Some(slice_core::rules::RulesFile::Broken(error));
    });
    run(&mut rt, 0.1);
    assert!(rt.find("automations/merge/broken").is_some());
    assert!(shows(&rt, "Line 6"), "names the line");
    assert!(
        rt.find("automations/merge/broken/open").is_some(),
        "links to the file"
    );
    assert!(
        rt.find("automations/merge/personal/0").is_some(),
        "personal rules still show"
    );
    rt.update(|s, _| {
        let q = &mut s.github.live.as_mut().unwrap().merge;
        q.file = None;
        q.loading = true;
    });
    run(&mut rt, 0.1);
    assert!(rt.find("automations/merge/loading").is_some());
}

#[test]
fn a_personal_rule_saves_to_this_device_and_reopens_as_saved() {
    let mut rt = open(page::scene_merge_list);
    click(&mut rt, "automations/merge/add");
    assert!(editor_open(&rt));
    assert!(
        rt.find("automations/editor/when").is_none(),
        "no When for a merge rule"
    );
    type_into(&mut rt, "automations/editor/name", "  Docs only  ");
    click(&mut rt, "automations/merge/scope/segment1");
    click(&mut rt, "automations/merge/approvals/plus");
    click(&mut rt, "automations/editor/confirm");
    assert!(!editor_open(&rt), "saved and closed");
    let saved = personal(&rt);
    let rule = saved
        .iter()
        .find(|r| r.name == "Docs only")
        .expect("saved under its trimmed name");
    assert_eq!((rule.mode, rule.approvals), (Mode::Ask, 2));
    click(&mut rt, "automations/merge/personal/1/edit");
    assert!(editor_open(&rt));
    assert!(shows(&rt, "Docs only"));
    assert_eq!(
        text_of(&rt, "automations/merge/approvals/value").as_deref(),
        Some("2")
    );
}

#[test]
fn a_duplicate_name_is_refused_ignoring_case_and_spaces() {
    let mut rt = open(page::scene_merge_list);
    click(&mut rt, "automations/merge/add");
    type_into(&mut rt, "automations/editor/name", " read IT myself ");
    click(&mut rt, "automations/merge/scope/segment1");
    click(&mut rt, "automations/editor/confirm");
    assert!(editor_open(&rt), "kept open");
    assert!(shows(&rt, "Another personal rule is named"));
    assert_eq!(personal(&rt).len(), 1);
    click(&mut rt, "automations/editor/cancel");
    click(&mut rt, "automations/merge/add");
    click(&mut rt, "automations/editor/confirm");
    assert!(
        shows(&rt, "Name the merge rule."),
        "an empty name is refused too"
    );
}

#[test]
fn personal_forces_ask_me() {
    let mut rt = open(page::scene_merge_list);
    click(&mut rt, "automations/merge/add");
    type_into(&mut rt, "automations/editor/name", "Mine");
    click(&mut rt, "automations/merge/mode/segment1");
    assert!(shows(&rt, "the merge App merges it on its own"));
    click(&mut rt, "automations/merge/scope/segment1");
    assert!(shows(&rt, "Personal rules are always Ask me"));
    rt.click("automations/merge/mode/segment1");
    run(&mut rt, 0.2);
    click(&mut rt, "automations/editor/confirm");
    let rule = personal(&rt)
        .into_iter()
        .find(|r| r.name == "Mine")
        .expect("saved");
    assert_eq!(rule.mode, Mode::Ask);
}

#[test]
fn only_the_repositorys_merge_methods_are_offered() {
    let mut rt = open(page::scene_merge_list);
    rt.update(|s, _| {
        s.github.live.as_mut().unwrap().repo.methods =
            vec![crate::github::Method::Squash, crate::github::Method::Rebase]
    });
    click(&mut rt, "automations/merge/add");
    assert!(rt.find("automations/merge/method/segment1").is_some());
    assert!(
        rt.find("automations/merge/method/segment2").is_none(),
        "two methods only"
    );
    assert!(!shows(&rt, "Merge commit"));
    type_into(&mut rt, "automations/editor/name", "Rebased");
    click(&mut rt, "automations/merge/scope/segment1");
    click(&mut rt, "automations/merge/method/segment1");
    click(&mut rt, "automations/editor/confirm");
    let rule = personal(&rt)
        .into_iter()
        .find(|r| r.name == "Rebased")
        .expect("saved");
    assert_eq!(rule.merge_method, Method::Rebase);
}

#[test]
fn the_approvals_stepper_counts_from_zero() {
    let mut rt = open(page::scene_merge_editor);
    let value = |rt: &Runtime<State>| text_of(rt, "automations/merge/approvals/value");
    assert_eq!(value(&rt).as_deref(), Some("1"));
    click(&mut rt, "automations/merge/approvals/minus");
    assert_eq!(value(&rt).as_deref(), Some("0"));
    rt.click("automations/merge/approvals/minus");
    run(&mut rt, 0.2);
    assert_eq!(value(&rt).as_deref(), Some("0"), "never below zero");
    click(&mut rt, "automations/merge/approvals/plus");
    click(&mut rt, "automations/merge/approvals/plus");
    click(&mut rt, "automations/merge/approvals/plus");
    assert_eq!(value(&rt).as_deref(), Some("3"));
}

#[test]
fn the_floor_shows_as_locked_rows_that_cant_be_removed() {
    let rt = open(page::scene_merge_editor);
    for i in 0..5 {
        assert!(
            rt.find(&format!("automations/merge/floor/{i}")).is_some(),
            "floor row {i}"
        );
        assert!(
            rt.find(&format!("automations/merge/floor/{i}/remove"))
                .is_none()
        );
    }
    for label in [
        "Not a draft and not from a fork",
        "Required checks passed",
        "No do-not-merge label",
    ] {
        assert!(shows(&rt, label), "{label}");
    }
    assert!(
        rt.find("automations/editor/condition/0").is_some(),
        "the rule's own conditions follow"
    );
}

#[test]
fn the_preview_judges_each_pull_request_with_its_first_reason() {
    let rt = open(page::scene_merge_editor);
    assert_eq!(
        text_of(&rt, "automations/preview/1482/verdict").as_deref(),
        Some("Ready")
    );
    assert_eq!(
        text_of(&rt, "automations/preview/1479/verdict").as_deref(),
        Some("Blocked")
    );
    assert_eq!(
        text_of(&rt, "automations/preview/1475/verdict").as_deref(),
        Some("Waiting")
    );
    assert_eq!(
        text_of(&rt, "automations/preview/1471/verdict").as_deref(),
        Some("Doesn’t apply")
    );
    assert!(rt.find("automations/preview/1475/why").is_some());
    assert_eq!(
        text_of(&rt, "automations/preview/count").as_deref(),
        Some("1 of 4 ready now")
    );
}

#[test]
fn personal_only_conditions_cant_be_saved_in_a_shared_rule() {
    let mut rt = app();
    rt.set_viewport((1440., 900.), 1.);
    rt.update(|s, _| page::scene_merge_draft(s, true, vec![Condition::AllFilesReviewed]));
    run(&mut rt, 0.3);
    click(&mut rt, "automations/merge/scope/segment0");
    assert!(
        rt.find("automations/editor/error").is_some(),
        "says so as soon as the rule turns shared"
    );
    type_into(&mut rt, "automations/editor/name", " v2");
    assert!(
        text_of(&rt, "automations/editor/error")
            .is_some_and(|t| t.contains("only works in a personal Ask me rule")),
        "and keeps saying so through other edits"
    );
    click(&mut rt, "automations/editor/confirm");
    assert!(editor_open(&rt), "kept open");
    assert!(
        rt.find("automations/merge/save/diff").is_none(),
        "no save dialog"
    );
    click(&mut rt, "automations/merge/scope/segment1");
    assert!(
        rt.find("automations/editor/error").is_none(),
        "fine again once personal"
    );
    click(&mut rt, "automations/editor/confirm");
    assert!(personal(&rt).iter().any(|r| r.name == "Draft rule v2"));
}

#[test]
fn a_door_condition_with_no_publishing_automation_warns_until_one_is_on() {
    let mut rt = open(page::scene_merge_warning);
    assert!(rt.find("automations/merge/warning").is_some());
    click(&mut rt, "automations/merge/warning/setup");
    assert!(
        shows(&rt, "New automation"),
        "the automation editor opens on a preset"
    );
    assert!(shows(&rt, "Publish door status"));
    click(&mut rt, "automations/editor/confirm");
    let rules = engine::rules(&rt.state).rules.clone();
    let made = rules
        .iter()
        .find(|r| r.name == "Publish door status")
        .expect("saved");
    assert!(made.enabled);
    assert!(
        made.actions
            .contains(&crate::automations::Action::PublishDoor)
    );
    assert!(editor_open(&rt), "back in the merge rule");
    assert!(rt.find("automations/merge/scope").is_some());
    assert!(rt.find("automations/merge/warning").is_none(), "cleared");
    click(&mut rt, "automations/editor/cancel");
    assert!(rt.find("automations/merge/shared/0/warning").is_none());
}

#[test]
fn a_disabled_publishing_automation_is_turned_on_from_the_rules_row() {
    let mut rt = open(page::scene_merge_warning);
    click(&mut rt, "automations/editor/cancel");
    rt.update(|s, _| {
        let mut rules = engine::rules(s).clone();
        let mut door = crate::automations::store::new_rule("Doors");
        door.actions = vec![crate::automations::Action::PublishDoor];
        rules.rules.push(door);
        let _ = engine::save_rules(s, rules);
    });
    run(&mut rt, 0.1);
    assert!(
        rt.find("automations/merge/shared/0/warning").is_some(),
        "an automation that is off doesn't count"
    );
    assert!(shows(&rt, "Turn on door status"));
    click(&mut rt, "automations/merge/shared/0/setup");
    assert!(rt.find("automations/merge/shared/0/warning").is_none());
}

#[test]
fn saving_a_shared_rule_shows_the_whole_files_diff() {
    let mut rt = open(page::scene_merge_editor);
    click(&mut rt, "automations/merge/approvals/plus");
    click(&mut rt, "automations/editor/confirm");
    assert!(rt.find("automations/merge/save/diff").is_some());
    assert!(
        !editor_open(&rt),
        "the save dialog stands in for the editor"
    );
    assert!(shows(&rt, "Comments in the file aren't kept."));
    assert!(shows(&rt, "approvals: 2"), "the new line");
    assert!(shows(&rt, "approvals: 1"), "the old line");
    assert!(
        shows(&rt, "# Shared merge rules"),
        "the dropped comment shows as removed"
    );
    assert!(shows(&rt, "Update merge rules: Backend with review"));
    assert_eq!(
        text_of(&rt, "automations/merge/save/confirm").as_deref(),
        Some("Open pull request")
    );
    click(&mut rt, "automations/merge/save/confirm");
    for _ in 0..20 {
        run(&mut rt, 0.1);
    }
    assert!(rt.find("automations/merge/save/diff").is_none(), "closed");
    assert!(!editor_open(&rt));
    assert!(shows(&rt, "Opened pull request #1490"));
    assert!(
        rt.find("automations/merge/opened").is_some(),
        "links the pull request"
    );
}

#[test]
fn a_failed_save_keeps_the_dialog_and_the_editors_changes() {
    let mut rt = open(page::scene_merge_editor);
    rt.update(|s, _| {
        page::scene_merge_github(
            s,
            Ok(false),
            Err("gh: .github/slice-merge.yml does not match 5b1f0c2e9a (HTTP 409)".into()),
        )
    });
    click(&mut rt, "automations/merge/approvals/plus");
    click(&mut rt, "automations/editor/confirm");
    click(&mut rt, "automations/merge/save/confirm");
    settle_save(&mut rt);
    assert!(
        rt.find("automations/merge/save/diff").is_some(),
        "kept open"
    );
    assert!(
        shows(&rt, "does not match 5b1f0c2e9a (HTTP 409)"),
        "GitHub's reason"
    );
    click(&mut rt, "automations/merge/save/cancel");
    assert!(editor_open(&rt), "the editor comes back");
    assert_eq!(
        text_of(&rt, "automations/merge/approvals/value").as_deref(),
        Some("2"),
        "with the change"
    );
}

#[test]
fn a_protected_branch_disables_commit() {
    let mut rt = open(page::scene_merge_editor);
    rt.update(|s, _| {
        page::scene_merge_github(
            s,
            Ok(true),
            Ok(Saved::Committed {
                commit: "abc".into(),
            }),
        )
    });
    click(&mut rt, "automations/merge/approvals/plus");
    click(&mut rt, "automations/editor/confirm");
    run(&mut rt, 0.5);
    assert!(shows(
        &rt,
        "main is protected, so changes go through a pull request."
    ));
    rt.click("automations/merge/save/how/segment1");
    run(&mut rt, 0.2);
    assert_eq!(
        text_of(&rt, "automations/merge/save/confirm").as_deref(),
        Some("Open pull request")
    );
}

#[test]
fn an_open_branch_takes_a_commit() {
    let mut rt = open(page::scene_merge_editor);
    rt.update(|s, _| {
        page::scene_merge_github(
            s,
            Ok(false),
            Ok(Saved::Committed {
                commit: "abc".into(),
            }),
        )
    });
    click(&mut rt, "automations/merge/approvals/plus");
    click(&mut rt, "automations/editor/confirm");
    run(&mut rt, 0.5);
    click(&mut rt, "automations/merge/save/how/segment1");
    assert_eq!(
        text_of(&rt, "automations/merge/save/confirm").as_deref(),
        Some("Commit to main")
    );
    click(&mut rt, "automations/merge/save/confirm");
    for _ in 0..20 {
        run(&mut rt, 0.1);
    }
    assert!(shows(&rt, "Committed to main"));
}

#[test]
fn deleting_a_shared_rule_shows_its_removal_and_a_personal_one_asks_first() {
    let mut rt = open(page::scene_merge_list);
    click(&mut rt, "automations/merge/shared/1/delete");
    let toasts: Vec<String> = rt.state.toasts.iter().map(|t| t.message.clone()).collect();
    assert!(
        rt.find("automations/merge/save/diff").is_some(),
        "{toasts:?}"
    );
    assert!(shows(
        &rt,
        "Delete “Dependency updates” from the shared rules"
    ));
    click(&mut rt, "automations/merge/save/cancel");
    click(&mut rt, "automations/merge/personal/0/delete");
    click(&mut rt, "automations/merge/delete/confirm");
    assert!(personal(&rt).is_empty());
    assert!(rt.find("automations/merge/personal/0").is_none());
}
