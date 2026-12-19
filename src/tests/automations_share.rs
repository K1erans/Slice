//! Share this rule headless: a personal merge rule copied into the shared rules file through the save dialog. A commit
//! removes the personal copy; a pull request marks it until the default branch's file holds it, and the mark clears
//! when the pull request closes unmerged. The action is disabled, with its reason, when the rule can't be shared.
use super::*;
use crate::automations::{engine, store};
use crate::github::Saved;
use crate::merge_queue;
use crate::views::pull_requests::automations as page;
use slice_core::rules::{self, MergeRule, Method, Mode, RulesFile, Snapshot};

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

fn personal_names(rt: &Runtime<State>) -> Vec<String> {
    engine::rules(&rt.state)
        .merge
        .iter()
        .map(|r| r.name.clone())
        .collect()
}

fn shares(rt: &Runtime<State>) -> Vec<store::Share> {
    engine::rules(&rt.state).shares.clone()
}

fn answer(rt: &mut Runtime<State>, saved: Saved) {
    rt.update(|s, _| page::scene_merge_github(s, Ok(false), Ok(saved)));
}

/// Clicks Share this rule, picks how to save, confirms, and waits for the canned answer.
fn share_as(rt: &mut Runtime<State>, commit: bool) {
    click(rt, "automations/merge/share");
    assert!(
        rt.find("automations/merge/save/diff").is_some(),
        "the save dialog opens"
    );
    assert!(shows(rt, "Share “Docs only” with the repository"));
    assert!(shows(rt, "name: Docs only"), "the diff adds the rule");
    run(rt, 0.5);
    if commit {
        click(rt, "automations/merge/save/how/segment1");
    }
    click(rt, "automations/merge/save/confirm");
    for _ in 0..20 {
        run(rt, 0.1);
    }
    assert!(rt.find("automations/merge/save/diff").is_none(), "saved");
}

/// Sets the queue as a read left it: the shared file and the open pull requests, then settles the marks.
fn read(rt: &mut Runtime<State>, shared: Vec<MergeRule>, open: &[u32]) {
    let open = open.to_vec();
    rt.update(move |s, _| {
        let q = &mut s.github.live.as_mut().unwrap().merge;
        if let Some(RulesFile::Rules(file)) = q.file.as_mut() {
            file.rules = shared;
        }
        q.entries = open
            .iter()
            .map(|&number| merge_queue::Entry {
                number,
                snap: Snapshot::default(),
                decision: rules::decide(
                    &RulesFile::Missing,
                    &rules::SettingsFile::Missing,
                    &[],
                    &Snapshot::default(),
                ),
            })
            .collect();
        merge_queue::settle_shares(s);
    });
    run(rt, 0.1);
}

fn named(name: &str) -> MergeRule {
    MergeRule {
        name: name.into(),
        mode: Mode::Ask,
        merge_method: Method::Squash,
        approvals: 0,
        conditions: Vec::new(),
    }
}

#[test]
fn sharing_as_a_commit_removes_the_personal_rule() {
    let mut rt = open(page::scene_merge_share);
    answer(
        &mut rt,
        Saved::Committed {
            commit: "c0ffee".into(),
        },
    );
    share_as(&mut rt, true);
    assert_eq!(personal_names(&rt), ["Read it myself"]);
    assert!(shares(&rt).is_empty());
    assert!(shows(&rt, "Committed to main"));
}

#[test]
fn sharing_as_a_pull_request_marks_the_rule_with_it() {
    let mut rt = open(page::scene_merge_share);
    share_as(&mut rt, false);
    assert_eq!(
        personal_names(&rt),
        ["Read it myself", "Docs only"],
        "it stays"
    );
    assert_eq!(
        shares(&rt),
        [store::Share {
            rule: "Docs only".into(),
            pr: 1490,
            url: "https://github.com/acme/slice/pull/1490".into(),
            missing: false,
        }]
    );
    assert!(shows(&rt, "Sharing in pull request #1490"));
    assert!(
        rt.find("automations/merge/personal/1/sharing/open")
            .is_some(),
        "links it"
    );
    click(&mut rt, "automations/merge/personal/1/edit");
    assert!(
        shows(&rt, "Sharing in pull request #1490."),
        "the editor says so too"
    );
    assert!(rt.find("automations/merge/share").is_some());
    assert!(shows(&rt, "Open #1490"), "a link stands in for Share");
    assert!(!shows(&rt, "Share this rule"));
}

#[test]
fn the_mark_clears_when_the_pull_request_closes_unmerged() {
    let mut rt = open(page::scene_merge_sharing);
    let shared = || vec![named("Backend with review")];
    read(&mut rt, shared(), &[1482, 1490]);
    assert_eq!(shares(&rt).len(), 1, "still open");
    read(&mut rt, shared(), &[1482]);
    assert_eq!(shares(&rt).len(), 1, "one read without it isn't enough");
    read(&mut rt, shared(), &[1482]);
    assert!(shares(&rt).is_empty(), "closed: the mark clears");
    assert!(
        personal_names(&rt).contains(&"Docs only".to_owned()),
        "the rule stays personal"
    );
    assert!(!shows(&rt, "Sharing in pull request"));
}

#[test]
fn a_pull_request_seen_open_again_keeps_its_mark() {
    let mut rt = open(page::scene_merge_sharing);
    read(&mut rt, Vec::new(), &[1482]);
    read(&mut rt, Vec::new(), &[1490]);
    read(&mut rt, Vec::new(), &[1482]);
    assert_eq!(shares(&rt).len(), 1, "a miss after a sighting starts over");
}

#[test]
fn the_rule_goes_once_the_default_branch_holds_it() {
    let mut rt = open(page::scene_merge_sharing);
    read(&mut rt, vec![named("  docs ONLY ")], &[]);
    assert_eq!(personal_names(&rt), ["Read it myself"]);
    assert!(shares(&rt).is_empty());
}

#[test]
fn an_unmarked_personal_rule_stays_even_when_a_shared_one_has_its_name() {
    let mut rt = open(page::scene_merge_sharing);
    read(&mut rt, vec![named("Read it myself")], &[1490]);
    assert_eq!(personal_names(&rt), ["Read it myself", "Docs only"]);
}

#[test]
fn a_broken_file_settles_nothing() {
    let mut rt = open(page::scene_merge_sharing);
    rt.update(|s, _| {
        let yaml = "version: 1\nrules:\n  - name: x\n    whne: {}\n";
        let e = slice_core::rules::parse(yaml, Default::default()).unwrap_err();
        s.github.live.as_mut().unwrap().merge.file = Some(RulesFile::Broken(e));
    });
    read(&mut rt, Vec::new(), &[]);
    read(&mut rt, Vec::new(), &[]);
    assert_eq!(shares(&rt).len(), 1);
}

/// Share this rule is shown disabled with `reason` under it, and clicking it opens nothing.
fn disabled(mut rt: Runtime<State>, reason: &str) {
    assert!(shows(&rt, "Share this rule"));
    assert!(shows(&rt, reason), "says why: {reason}");
    rt.click("automations/merge/share");
    run(&mut rt, 0.2);
    assert!(
        rt.find("automations/merge/save/diff").is_none(),
        "nothing opens"
    );
}

#[test]
fn personal_only_conditions_cant_be_shared() {
    disabled(
        open(page::scene_merge_share_personal_only),
        "Files reviewed and Comments posted only work in personal rules. Remove them to share this rule.",
    );
}

#[test]
fn a_broken_or_unread_file_cant_take_a_shared_rule() {
    disabled(
        open(page::scene_merge_share_broken),
        "Fix the file on GitHub first.",
    );
    let mut rt = open(page::scene_merge_share);
    rt.update(|s, _| {
        let q = &mut s.github.live.as_mut().unwrap().merge;
        q.file = None;
        q.error = Some("gh: Server Error (HTTP 500)".into());
    });
    run(&mut rt, 0.1);
    disabled(rt, "Slice couldn’t read the shared rules.");
}

#[test]
fn a_shared_rule_of_the_same_name_ignoring_case_and_spaces_blocks_it() {
    disabled(
        open(page::scene_merge_share_taken),
        "A shared rule is already named “Docs only”.",
    );
}

#[test]
fn unsaved_changes_block_it() {
    let mut rt = open(page::scene_merge_share);
    assert!(!shows(&rt, "Save your changes first"));
    click(&mut rt, "automations/merge/approvals/plus");
    disabled(rt, "Save your changes first, then share the rule.");
}

#[test]
fn a_shareable_rule_says_what_sharing_does() {
    let rt = open(page::scene_merge_share);
    assert!(shows(&rt, "Share this rule"));
    assert!(shows(
        &rt,
        "This personal copy goes once the shared one is on main."
    ));
}

#[test]
fn deleting_a_marked_rule_drops_its_mark() {
    let mut rt = open(page::scene_merge_sharing);
    click(&mut rt, "automations/merge/personal/1/delete");
    click(&mut rt, "automations/merge/delete/confirm");
    assert_eq!(personal_names(&rt), ["Read it myself"]);
    assert!(shares(&rt).is_empty());
}

#[test]
fn an_older_rules_file_without_marks_loads_and_marks_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let old =
        serde_json::json!({"rules": [], "sensitive": ["**/billing/**"], "merge": [named("Mine")]});
    std::fs::write(dir.path().join("rules.json"), old.to_string()).unwrap();
    let loaded = store::load_rules(dir.path());
    assert_eq!(loaded.merge.len(), 1, "{loaded:?}");
    assert!(loaded.shares.is_empty());
    let mut marked = loaded.clone();
    marked.shares.push(store::Share {
        rule: "Mine".into(),
        pr: 7,
        url: "https://github.com/acme/slice/pull/7".into(),
        missing: true,
    });
    store::save_rules(dir.path(), &marked).unwrap();
    assert_eq!(store::load_rules(dir.path()), marked);
    store::save_rules(dir.path(), &loaded).unwrap();
    let text = std::fs::read_to_string(dir.path().join("rules.json")).unwrap();
    assert!(!text.contains("shares"), "no marks, no key: {text}");
}

#[test]
fn a_rule_being_shared_cant_be_saved_until_its_pull_request_lands() {
    let mut rt = open(page::scene_merge_sharing_editor);
    assert!(shows(
        &rt,
        "Being shared in pull request #1490. Change it there, or here once it merges."
    ));
    let before = engine::rules(&rt.state).merge.clone();
    click(&mut rt, "automations/merge/approvals/plus");
    rt.click("automations/editor/confirm");
    run(&mut rt, 0.2);
    assert_eq!(engine::rules(&rt.state).merge, before, "nothing saved");
    assert!(
        rt.find("automations/editor/confirm").is_some(),
        "the editor stays open"
    );
    assert_eq!(shares(&rt).len(), 1, "the mark stays");
}
