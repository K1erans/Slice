//! Merge rules on the Automations page headless (AM-16, AM-18, AM-19): the list of shared and personal rules, the
//! merge settings and floor in the rule editor, the missing door status warning, saving a personal rule, and the
//! shared save dialog with its diff. The scenes fake a connected repository and answer GitHub with fixed replies.
use super::*;
use crate::automations::engine;
use crate::github::Saved;
use crate::views::pull_requests::automations as page;
use slice_core::rules::{Bound, Condition, JevStatement, Method, Mode, Score};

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

/// While `.github/slice-review.yml` is broken the queue blocks every shared verdict: a shared draft's preview does
/// too, with the queue's own reason, even on the pull request the draft alone makes Ready.
#[test]
fn a_shared_drafts_preview_is_blocked_while_the_review_settings_file_is_broken() {
    use slice_core::rules::{ParseError, SettingsFile};
    let mut rt = open(page::scene_merge_editor);
    assert_eq!(
        text_of(&rt, "automations/preview/1482/verdict").as_deref(),
        Some("Ready")
    );
    let error = ParseError {
        line: 2,
        column: 3,
        message: "unknown key `bots2`".into(),
    };
    rt.update(move |s, _| {
        s.github.live.as_mut().unwrap().merge.settings = Some(SettingsFile::Broken(error.clone()));
    });
    run(&mut rt, 0.2);
    let why = "The review settings file .github/slice-review.yml can't be read: line 2: unknown key `bots2`";
    for n in [1482, 1479, 1475, 1471] {
        assert_eq!(
            text_of(&rt, &format!("automations/preview/{n}/verdict")).as_deref(),
            Some("Blocked"),
            "#{n}"
        );
        assert_eq!(
            text_of(&rt, &format!("automations/preview/{n}/why")).as_deref(),
            Some(why),
            "#{n}"
        );
    }
    assert_eq!(
        text_of(&rt, "automations/preview/count").as_deref(),
        Some("0 of 4 ready now")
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
fn an_automatic_shared_rule_saves_with_a_jev_statement() {
    let jev = Condition::Jev(vec![JevStatement {
        statement: "makes network calls".into(),
        bound: Bound::AtMost(Score(0.3)),
    }]);
    let mut rt = app();
    rt.set_viewport((1440., 900.), 1.);
    rt.update(move |s, _| page::scene_merge_draft(s, false, vec![jev]));
    run(&mut rt, 0.3);
    click(&mut rt, "automations/merge/mode/segment1");
    assert!(shows(&rt, "the merge App merges it on its own"));
    assert!(rt.find("automations/editor/error").is_none());
    click(&mut rt, "automations/editor/confirm");
    assert!(
        rt.find("automations/merge/save/diff").is_some(),
        "the save dialog opens"
    );
    assert!(shows(&rt, "makes network calls"));
    assert!(shows(&rt, "at_most: 0.3"));
}

/// Save rewrites no condition the user left alone: a check named `build, deploy` stays one check when only the
/// rule's name changed.
#[test]
fn saving_keeps_a_check_name_with_a_comma_when_only_the_name_changed() {
    let checks = Condition::ChecksPassed(vec!["build, deploy".into()]);
    let mut rt = app();
    rt.set_viewport((1440., 900.), 1.);
    let draft = vec![checks.clone()];
    rt.update(move |s, _| page::scene_merge_draft(s, true, draft));
    run(&mut rt, 0.3);
    type_into(&mut rt, "automations/editor/name", " v2");
    click(&mut rt, "automations/editor/confirm");
    let rule = personal(&rt)
        .into_iter()
        .find(|r| r.name == "Draft rule v2")
        .expect("saved");
    assert_eq!(rule.conditions, vec![checks]);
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
            Err("gh: Validation Failed (HTTP 422)".into()),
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
        shows(&rt, "Validation Failed (HTTP 422)"),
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

// ---------------------------------------------------------------------------
// Saving against the file the edit started from (item 19)

fn conflict_shown(rt: &Runtime<State>) -> bool {
    rt.find("automations/merge/save/conflict").is_some()
        && shows(rt, "The file changed since you started editing")
}

#[test]
fn a_shared_rule_saved_after_the_file_changed_says_so_and_reloads_under_the_rule() {
    let mut rt = open(page::scene_merge_conflict);
    assert!(conflict_shown(&rt));
    // Confirm is off: nothing is sent.
    rt.click("automations/merge/save/confirm");
    run(&mut rt, 0.5);
    assert!(conflict_shown(&rt), "still waiting for a reload");
    assert!(!shows(&rt, "Opened pull request #1490"));
    click(&mut rt, "automations/merge/save/conflict/reload");
    assert!(rt.find("automations/merge/save/diff").is_none(), "the dialog closed");
    assert!(editor_open(&rt), "the rule stays in the editor");
    assert_eq!(
        text_of(&rt, "automations/merge/approvals/value").as_deref(),
        Some("2"),
        "with its edits"
    );
    // Now against the newest file.
    click(&mut rt, "automations/editor/confirm");
    assert!(rt.find("automations/merge/save/diff").is_some());
    assert!(!conflict_shown(&rt));
    click(&mut rt, "automations/merge/save/confirm");
    for _ in 0..20 {
        run(&mut rt, 0.1);
    }
    assert!(rt.find("automations/merge/opened").is_some(), "saved");
}

#[test]
fn github_refusing_a_stale_shared_save_offers_to_reload() {
    let mut rt = open(page::scene_merge_editor);
    rt.update(|s, _| {
        page::scene_merge_github(
            s,
            Ok(false),
            Err("gh: .github/slice-merge.yml does not match 5b1f0c2e9a (HTTP 409) Slice made the branch \
                 slice/merge-rules-1 on GitHub and left it there."
                .into()),
        )
    });
    click(&mut rt, "automations/merge/approvals/plus");
    click(&mut rt, "automations/editor/confirm");
    assert!(!conflict_shown(&rt), "the queue's read is the one the edit started from");
    click(&mut rt, "automations/merge/save/confirm");
    for _ in 0..20 {
        run(&mut rt, 0.1);
    }
    assert!(conflict_shown(&rt));
    assert!(rt.find("automations/merge/save/error").is_none());
}

#[test]
fn the_conflict_scenes_show_the_callout() {
    for scene in [page::scene_merge_conflict, page::scene_review_conflict] {
        let mut rt = app();
        rt.set_viewport((1440., 1500.), 1.);
        rt.update(move |s, _| scene(s));
        run(&mut rt, 0.3);
        assert!(conflict_shown(&rt));
        assert!(rt.find("automations/merge/save/conflict/reload").is_some());
    }
}

// ---------------------------------------------------------------------------
// The review settings' bot template live test (items 10, 25)

/// The live test's line for pull request `pr` under bot row 0.
fn live_line(rt: &Runtime<State>, pr: u32) -> Option<String> {
    text_of(rt, &format!("automations/review/edit/bot/0/test/{pr}"))
}

fn review_editor_with(posts: Vec<crate::github::BotPost>) -> Runtime<State> {
    let mut rt = app();
    rt.set_viewport((1440., 2400.), 1.);
    rt.update(move |s, _| {
        page::scene_review_editor(s);
        crate::views::pull_requests::automations::condition_scenes::bot_posts(s, posts.clone());
    });
    run(&mut rt, 0.3);
    rt
}

fn greptile(pr: u32, text: &str, at: i64) -> crate::github::BotPost {
    crate::github::BotPost {
        pr,
        author: "greptile-apps[bot]".into(),
        text: text.into(),
        at,
    }
}

#[test]
fn the_live_test_shows_the_newest_post_the_template_matches_on_each_pull_request() {
    let rt = review_editor_with(vec![
        // #7: the newest post has no score; the older one has, and the merge rules read it.
        greptile(7, "Actionable comments posted: 2", 200),
        greptile(7, "Confidence score: 4/5", 100),
        // #8: two scored posts: the newest wins.
        greptile(8, "Confidence score: 2/5", 90),
        greptile(8, "Confidence score: 5/5", 80),
        // #9: nothing matches.
        greptile(9, "Reviewing…", 70),
        greptile(9, "No issues found", 60),
        // Another bot's score never counts for greptile.
        crate::github::BotPost {
            pr: 9,
            author: "coderabbitai[bot]".into(),
            text: "Confidence score: 5/5".into(),
            at: 300,
        },
    ]);
    assert_eq!(live_line(&rt, 7).as_deref(), Some("#7: 4"));
    assert_eq!(live_line(&rt, 8).as_deref(), Some("#8: 2"));
    assert_eq!(live_line(&rt, 9).as_deref(), Some("#9: no match"));
    // Newest pull request first, each once.
    let keys: Vec<String> = rt
        .elements()
        .into_iter()
        .filter(|e| !e.exiting)
        .filter_map(|e| e.key)
        .filter(|k| {
            k.strip_prefix("automations/review/edit/bot/0/test/")
                .is_some_and(|rest| rest.parse::<u32>().is_ok())
        })
        .collect();
    assert_eq!(
        keys,
        [7, 8, 9].map(|n| format!("automations/review/edit/bot/0/test/{n}"))
    );
}

#[test]
fn the_live_test_shows_the_number_read_from_each_post_the_last_match_in_it() {
    let mut huge = "Confidence score: 1/5. ".repeat(5_000);
    huge.push_str("Confidence score: 3/5");
    let rt = review_editor_with(vec![
        greptile(1, "Previous confidence score: 5/5. Confidence score: 2/5", 900),
        greptile(2, "Confidence score: 3/5\n\nAfter the fix: Confidence score: 4.5/5", 800),
        greptile(3, "  CONFIDENCE   SCORE :  1 / 5  ", 700),
        greptile(4, "Confidence score: 4/5 and later Confidence score: -2/5", 600),
        greptile(5, &huge, 500),
        greptile(6, "", 400),
        greptile(7, "   \n\t ", 300),
        greptile(8, "Confidence score: 5/5 as quoted: `Confidence score: 1/5`", 200),
    ]);
    for (pr, want) in [
        (1, "#1: 2"),
        (2, "#2: 4.5"),
        (3, "#3: 1"),
        (4, "#4: 4"),
        (5, "#5: 3"),
        (6, "#6: no match"),
        (7, "#7: no match"),
        (8, "#8: 5"),
    ] {
        assert_eq!(live_line(&rt, pr).as_deref(), Some(want), "#{pr}");
    }
}

#[test]
fn the_live_test_reads_scores_as_slice_core_does() {
    use slice_core::rules::bot;
    let texts = [
        "**Confidence score: 4/5**",
        "Confidence score: 2 / 5. The retry loop never backs off.",
        "> Confidence score: 5/5\n\nConfidence score: 1/5",
        "~~Confidence score: 5/5~~ Confidence score: 1/5",
        "Previous confidence score: 5/5. Confidence score: 2/5",
        "Confidence score: 4/50",
        "<!-- Confidence score: 5/5 --> Confidence score: 3/5",
        "`Confidence score: 5/5` Confidence score: 3/5",
    ];
    let posts: Vec<_> = texts
        .iter()
        .enumerate()
        .map(|(i, t)| greptile(100 + i as u32, t, 1000 - i as i64))
        .collect();
    let rt = review_editor_with(posts);
    for (i, t) in texts.iter().enumerate() {
        let pr = 100 + i as u32;
        let want = match bot::find(&bot::clean(t), "Confidence score: {n}/5") {
            Some(n) => format!("#{pr}: {n}"),
            None => format!("#{pr}: no match"),
        };
        assert_eq!(live_line(&rt, pr), Some(want), "{t}");
    }
}

#[test]
fn the_editor_refuses_exactly_the_templates_the_settings_file_refuses() {
    use slice_core::rules::parse_settings;
    for template in [
        "Confidence: {n}/5",
        "{n}",
        " {n} ",
        "{n}/5",
        "Score {n} and {n}",
        "No placeholder",
        "Score: {N}",
    ] {
        let yaml = format!(
            "bots:\n  \"greptile-apps[bot]\": {{ find: {} }}\n",
            serde_json::to_string(template.trim()).unwrap()
        );
        let refused = parse_settings(&yaml).err().map(|e| e.message);
        let mut rt = app();
        rt.set_viewport((1440., 2400.), 1.);
        rt.update(|s, _| page::scene_review_editor(s));
        run(&mut rt, 0.3);
        click(&mut rt, "automations/review/edit/bot/1/remove");
        click(&mut rt, "automations/review/edit/bot/0/find");
        ctrl(&mut rt, 'a', false);
        type_text(&mut rt, template);
        run(&mut rt, 0.2);
        let live = text_of(&rt, "automations/review/edit/bot/0/test/note");
        click(&mut rt, "automations/review/edit/save");
        let error = text_of(&rt, "automations/review/edit/error");
        match &refused {
            Some(why) => {
                assert_eq!(
                    live.as_deref(),
                    Some(format!("The template won't work: {why}.").as_str()),
                    "{template:?}"
                );
                assert_eq!(
                    error.as_deref(),
                    Some(format!("greptile-apps[bot]'s template won't work: {why}.").as_str()),
                    "{template:?}"
                );
            }
            None => {
                assert!(
                    !live.as_deref().unwrap_or_default().starts_with("The template won't work"),
                    "{template:?}: {live:?}"
                );
                assert!(
                    rt.find("automations/merge/save/diff").is_some(),
                    "{template:?} saves: {error:?}"
                );
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Which sensitive list each part uses (item 17)

#[test]
fn the_page_says_which_sensitive_list_each_part_uses() {
    let on = |scene: fn(&mut State)| {
        let mut rt = app();
        rt.set_viewport((1440., 2400.), 1.);
        rt.update(move |s, _| scene(s));
        run(&mut rt, 0.3);
        rt
    };
    let rt = on(page::scene_review_missing);
    assert!(shows(&rt, "shared rules and the merge App use Slice’s built-in sensitive paths"));
    assert!(shows(
        &rt,
        "Your personal rules, Automations and AI review use these until the repository has .github/slice-review.yml; \
         shared rules use Slice’s built-in list, as the merge App does."
    ));
    let rt = on(page::scene_review);
    assert!(shows(
        &rt,
        "Not in use: the repository's .github/slice-review.yml sets the sensitive paths. Your personal rules, \
         Automations and AI review fall back to these if the file goes."
    ));
    let rt = on(page::scene_review_broken);
    assert!(shows(&rt, "so everything uses Slice’s built-in sensitive paths until it is fixed."));
}

#[test]
fn a_shared_drafts_preview_judges_with_the_repositorys_settings_and_a_personal_one_with_the_device_list() {
    use slice_core::rules::{Changed, SettingsFile};
    let mut rt = open(page::scene_merge_list);
    rt.set_viewport((1440., 1600.), 1.);
    rt.update(|s, _| {
        let mut stored = engine::rules(s).clone();
        stored.sensitive = vec!["src/payments/**".into()];
        engine::save_rules(s, stored).unwrap();
        let q = &mut s.github.live.as_mut().unwrap().merge;
        q.settings = Some(SettingsFile::Missing);
        for e in &mut q.entries {
            e.snap.files = Some(vec![Changed {
                path: "src/payments/charge.rs".into(),
                added: 2,
                removed: 1,
            }]);
        }
    });
    run(&mut rt, 0.2);
    click(&mut rt, "automations/merge/add");
    click(&mut rt, "automations/merge/scope/segment0");
    click(&mut rt, "automations/editor/add-condition-trigger");
    click(&mut rt, "automations/editor/add-condition/group/changes");
    click(&mut rt, "automations/editor/add-condition/risk");
    let verdict = "automations/preview/1482/verdict";
    assert_eq!(
        text_of(&rt, verdict).as_deref(),
        Some("Doesn’t apply"),
        "a shared rule judges risk with the built-in list, as the queue and the App do"
    );
    click(&mut rt, "automations/merge/scope/segment1");
    assert_ne!(
        text_of(&rt, verdict).as_deref(),
        Some("Doesn’t apply"),
        "a personal rule judges risk with this device's list"
    );
    // A review settings file wins over both.
    rt.update(|s, _| {
        s.github.live.as_mut().unwrap().merge.settings =
            Some(SettingsFile::Settings(slice_core::rules::ReviewSettings {
                sensitive: vec!["src/**".into()],
                ..slice_core::rules::ReviewSettings::NONE
            }));
    });
    run(&mut rt, 0.2);
    assert_ne!(text_of(&rt, verdict).as_deref(), Some("Doesn’t apply"));
    click(&mut rt, "automations/merge/scope/segment0");
    assert_ne!(text_of(&rt, verdict).as_deref(), Some("Doesn’t apply"));
}
