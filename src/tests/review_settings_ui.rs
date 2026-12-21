//! The repository's review settings on the Automations page headless: the file as read, missing with the device
//! fallback, broken, the editor with each bot template's live test, the save dialog's diff of
//! `.github/slice-review.yml`, the bot score row's missing-template warning, and the queue history's met lines.
use super::*;
use crate::github::Saved;
use crate::views::pull_requests::automations as page;
use slice_core::rules::SETTINGS_PATH;

fn open(scene: fn(&mut State)) -> Runtime<State> {
    let mut rt = app();
    // Tall enough that the whole page shows without scrolling.
    rt.set_viewport((1440., 2400.), 1.);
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

fn type_into(rt: &mut Runtime<State>, key: &str, text: &str) {
    click(rt, key);
    type_text(rt, text);
}

/// Waits for the save dialog's background work (the protection check, the save) to answer.
fn settle(rt: &mut Runtime<State>) {
    for _ in 0..30 {
        run(rt, 0.1);
        if rt.find("automations/merge/save/diff").is_none() {
            return;
        }
    }
}

#[test]
fn the_settings_as_read_show_under_the_merge_rules() {
    let rt = open(page::scene_review);
    let y = |key: &str| rt.find(key).expect("on screen").1;
    assert!(y("automations/merge") < y("automations/review"));
    assert!(y("automations/review") < y("automations/rules"));
    for label in [
        "**/auth/**",
        "vendor/**",
        "greptile-apps[bot]",
        "Confidence score: {n}/5",
    ] {
        assert!(shows(&rt, label), "{label}");
    }
    assert!(rt.find("automations/review/edit-button").is_some());
    assert!(
        shows(&rt, "Not in use"),
        "the device's list says the file sets the paths"
    );
}

#[test]
fn a_missing_file_says_which_list_each_part_uses_and_offers_to_create_it() {
    let mut rt = open(page::scene_review_missing);
    assert!(rt.find("automations/review/missing").is_some());
    assert!(shows(
        &rt,
        "shared rules and the merge App use Slice’s built-in sensitive paths, and your personal rules, Automations \
         and AI review use this device’s"
    ));
    assert!(
        rt.find("automations/sensitive/input").is_some(),
        "the device editor stays"
    );
    assert!(rt.find("automations/review/edit-button").is_none());
    click(&mut rt, "automations/review/create");
    assert!(rt.find("automations/review/edit/sensitive").is_some());
    // The new file starts from this device's paths, whitespace and duplicates tidied on save.
    type_into(
        &mut rt,
        "automations/review/edit/jev",
        "  vendor/**  \n\nvendor/**\n",
    );
    click(&mut rt, "automations/review/edit/save");
    assert!(rt.find("automations/merge/save/diff").is_some());
    assert!(shows(&rt, "Add review settings to the repository"));
    assert!(shows(&rt, &format!("Slice writes {SETTINGS_PATH}")));
    let all = rt.elements();
    let diff = all
        .iter()
        .find(|e| !e.exiting && e.key.as_deref() == Some("automations/merge/save/diff"))
        .expect("the diff");
    let skip = all
        .iter()
        .filter(|e| !e.exiting && e.path.starts_with(&format!("{}/", diff.path)))
        .filter(|e| e.text.as_deref().is_some_and(|t| t.contains("vendor/**")))
        .count();
    assert_eq!(skip, 1, "one vendor/** line in the diff");
}

#[test]
fn a_broken_file_shows_its_line_and_cannot_be_edited() {
    let rt = open(page::scene_review_broken);
    assert!(rt.find("automations/review/broken").is_some());
    assert!(shows(&rt, "Line 4"), "names the line");
    assert!(rt.find("automations/review/broken/open").is_some());
    assert!(rt.find("automations/review/edit-button").is_none());
    assert!(rt.find("automations/review/create").is_none());
    assert!(
        rt.find("automations/review/sensitive").is_none(),
        "nothing to show from a broken file"
    );
    assert!(
        shows(
            &rt,
            "Meanwhile Automations and the review tools use Slice’s built-in sensitive paths."
        ),
        "not the device's"
    );
}

#[test]
fn each_template_is_tried_on_its_bots_recent_posts() {
    let mut rt = open(page::scene_review_editor);
    let test = "automations/review/edit/bot/0/test";
    for (pr, line) in [
        (1482, "#1482: 4"),
        (1479, "#1479: 2"),
        (1475, "#1475: no match"),
        (1471, "#1471: 5"),
    ] {
        assert!(rt.find(&format!("{test}/{pr}")).is_some(), "{line}");
        assert!(shows(&rt, line), "{line}");
    }
    assert!(shows(&rt, "coderabbitai[bot] hasn't posted"));
    // A second {n} and the template isn't tried.
    type_into(&mut rt, "automations/review/edit/bot/0/find", " {n}");
    assert!(shows(&rt, "The template won't work: "));
    assert!(rt.find(&format!("{test}/1482")).is_none());
}

#[test]
fn bad_bot_rows_keep_the_editor_with_the_reason() {
    let mut rt = open(page::scene_review_editor);
    // The second row names coderabbit and has no template.
    click(&mut rt, "automations/review/edit/save");
    assert!(shows(&rt, "Add the text coderabbitai[bot]'s score sits in"));
    assert!(rt.find("automations/merge/save/diff").is_none());
    // greptile again, case and spaces aside.
    click(&mut rt, "automations/review/edit/bot/1/remove");
    click(&mut rt, "automations/review/edit/add-bot");
    type_into(
        &mut rt,
        "automations/review/edit/bot/1/login",
        "  GREPTILE-apps[bot] ",
    );
    type_into(&mut rt, "automations/review/edit/bot/1/find", "Score {n}");
    click(&mut rt, "automations/review/edit/save");
    assert!(shows(&rt, "GREPTILE-apps[bot] is listed twice"));
    // A blank row is left out.
    click(&mut rt, "automations/review/edit/bot/1/remove");
    click(&mut rt, "automations/review/edit/add-bot");
    type_into(
        &mut rt,
        "automations/review/edit/sensitive",
        "\npayments/**",
    );
    click(&mut rt, "automations/review/edit/save");
    assert!(rt.find("automations/merge/save/diff").is_some());
}

#[test]
fn saving_shows_the_settings_files_diff_and_commits_or_opens_a_pull_request() {
    let mut rt = open(page::scene_review_save);
    assert!(rt.find("automations/merge/save/diff").is_some());
    assert!(shows(&rt, "Save the review settings"));
    assert!(shows(&rt, "payments/**"), "the new line");
    assert!(shows(&rt, "coderabbitai[bot]"));
    assert!(shows(&rt, "Update Slice review settings"));
    click(&mut rt, "automations/merge/save/confirm");
    settle(&mut rt);
    assert!(rt.find("automations/merge/save/diff").is_none(), "closed");
    assert!(
        rt.find("automations/review/edit").is_none(),
        "the editor closed"
    );
    assert!(
        rt.find("automations/review/opened").is_some(),
        "links the pull request"
    );
    assert!(
        rt.find("automations/merge/opened").is_none(),
        "not the merge rules' notice"
    );
    // A commit instead.
    rt.update(|s, _| {
        page::scene_review_save(s);
        page::scene_merge_github(
            s,
            Ok(false),
            Ok(Saved::Committed {
                commit: "abc".into(),
            }),
        );
    });
    run(&mut rt, 0.3);
    rt.click("automations/merge/save/how/segment1");
    run(&mut rt, 0.2);
    click(&mut rt, "automations/merge/save/confirm");
    settle(&mut rt);
    assert!(shows(&rt, "Committed to main"));
    assert!(rt.find("automations/review/edit").is_none());
}

#[test]
fn nothing_changed_says_so() {
    let mut rt = open(page::scene_review);
    click(&mut rt, "automations/review/edit-button");
    click(&mut rt, "automations/review/edit/save");
    assert!(shows(&rt, "Nothing changed in the review settings."));
    click(&mut rt, "automations/review/edit/cancel");
    assert!(rt.find("automations/review/edit").is_none());
}

#[test]
fn a_bot_score_without_a_template_warns_in_the_row_and_on_save() {
    let mut rt = open(page::scene_merge_bot_template);
    assert!(
        (0..8).any(|i| rt
            .find(&format!("automations/editor/condition/{i}/no-template"))
            .is_some()),
        "the bot score row warns"
    );
    assert!(shows(
        &rt,
        "No template for greptile-apps[bot] in .github/slice-review.yml. This rule stays Blocked until one is added."
    ));
    click(&mut rt, "automations/merge/approvals/plus");
    click(&mut rt, "automations/editor/confirm");
    assert!(
        rt.find("automations/merge/save/warning").is_some(),
        "the save dialog warns"
    );
}

#[test]
fn the_queue_history_lists_what_a_merge_met() {
    let mut rt = app();
    rt.set_viewport((1440., 900.), 1.);
    rt.update(|s, _| crate::views::pull_requests::auto_merge::live_scenes::app_log(s));
    run(&mut rt, 0.3);
    let merged = rt
        .elements()
        .iter()
        .filter(|e| !e.exiting)
        .filter_map(|e| e.key.clone())
        .filter(|k| k.contains("/met/"))
        .collect::<Vec<_>>();
    assert_eq!(merged.len(), 3, "{merged:?}");
    for line in [
        "Required checks passed",
        "No changes requested",
        "Only touches docs/** or **/*.md",
    ] {
        assert!(shows(&rt, line), "{line}");
    }
}

#[test]
fn the_review_settings_save_dialog_says_the_settings_change() {
    let mut rt = open(page::scene_review_save);
    assert!(shows(&rt, "The settings change when it merges."));
    rt.click("automations/merge/save/how/segment1");
    run(&mut rt, 0.2);
    assert!(shows(&rt, "The settings change right away."));
    assert!(!shows(&rt, "The rules change"));
}

/// The bot score row's warning, if it shows one.
fn template_warning(rt: &Runtime<State>) -> Option<String> {
    let all = rt.elements();
    let row = (0..8)
        .map(|i| format!("automations/editor/condition/{i}/no-template"))
        .find_map(|key| {
            all.iter()
                .find(|e| !e.exiting && e.key.as_deref() == Some(&key))
        })?;
    all.iter()
        .filter(|e| !e.exiting && e.path.starts_with(&format!("{}/", row.path)))
        .find_map(|e| e.text.clone())
}

#[test]
fn a_broken_or_unread_settings_file_is_never_blamed_on_a_missing_template() {
    let mut rt = open(page::scene_merge_bot_template_broken);
    assert_eq!(
        template_warning(&rt).as_deref(),
        Some(
            "Slice can’t read .github/slice-review.yml, so this rule stays Blocked until the file is fixed."
        )
    );
    // Not read yet: nothing to say.
    rt.update(|s, _| s.github.live.as_mut().unwrap().merge.settings = None);
    run(&mut rt, 0.2);
    assert_eq!(template_warning(&rt), None);
    // Read, and greptile has a template: nothing either.
    rt.update(|s, _| {
        s.github.live.as_mut().unwrap().merge.settings = Some(crate::merge_queue::parse_settings(
            Some("bots:\n  \"greptile-apps[bot]\": { find: \"Confidence score: {n}/5\" }\n"),
        ))
    });
    run(&mut rt, 0.2);
    assert_eq!(template_warning(&rt), None);
}

/// f2's leftover: with the settings file broken, the editor's preview says on each pull request that Slice can't read
/// the file, not that its bot has no template: a shared draft in the queue's words, a personal one briefly.
#[test]
fn the_preview_blames_a_broken_settings_file_not_a_missing_template() {
    let mut rt = open(page::scene_merge_bot_template_broken);
    let whys = |rt: &Runtime<State>| -> Vec<String> {
        rt.elements()
            .into_iter()
            .filter(|e| {
                !e.exiting
                    && e.key.as_deref().is_some_and(|k| {
                        k.starts_with("automations/preview/") && k.ends_with("/why")
                    })
            })
            .filter_map(|e| e.text)
            .collect()
    };
    let shared = whys(&rt);
    assert!(!shared.is_empty(), "the preview shows its reasons");
    let file = format!("The review settings file {SETTINGS_PATH} can't be read: ");
    assert!(shared.iter().all(|w| w.starts_with(&file)), "{shared:?}");
    // A personal draft with the same condition: the queue doesn't block personal rules on the file.
    rt.update(|s, _| {
        let broken = s.github.live.as_ref().unwrap().merge.settings.clone();
        page::scene_merge_draft(
            s,
            true,
            vec![slice_core::rules::Condition::BotScore(
                slice_core::rules::BotScore {
                    from: "greptile-apps[bot]".into(),
                    at_least: slice_core::rules::Score(4.0),
                },
            )],
        );
        s.github.live.as_mut().unwrap().merge.settings = broken;
    });
    run(&mut rt, 0.2);
    let whys = whys(&rt);
    assert!(!whys.is_empty(), "the preview shows its reasons");
    assert!(whys.iter().all(|w| !w.contains("No template")), "{whys:?}");
    assert!(
        whys.iter()
            .any(|w| w == &format!("Slice can’t read {SETTINGS_PATH}.")),
        "{whys:?}"
    );
}
