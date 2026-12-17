//! The panels' own bookkeeping, through the app on a fixture repository: Custom review's rules shared by every
//! panel of one repository, and Ask AI following the change it is about.
use std::fs;
use std::time::{Duration, Instant};

use rune::Runtime;

use super::*;
use crate::local::tests::{open_local, settle};
use crate::tests::ai_ui::{Fake, changed_repo, press, shows, tools_tab, wait};

const LOCAL: ReviewTarget = ReviewTarget::LocalChanges;
const BRANCH: ReviewTarget = ReviewTarget::Branch;

/// The rules a panel holds, and its editor's text.
fn rules(rt: &Runtime<State>, target: &ReviewTarget) -> (Vec<String>, String) {
    let p = panel(&rt.state, target).expect("an open panel");
    let list = p.rules.as_ref().map(|r| r.list().to_vec());
    (list.unwrap_or_default(), p.rules_edit.text.clone())
}

/// Opens Custom review on `target` and lets it read the repository's rules.
fn custom(rt: &mut Runtime<State>, target: &ReviewTarget) {
    rt.update(|s, tx| {
        open(s, target.clone());
        panel_mut(s, target).expect("just opened").method = Method::Custom;
        poll(s, 0.0, tx);
    });
}

fn save(rt: &mut Runtime<State>, target: &ReviewTarget, text: &str) {
    rt.update(|s, tx| {
        panel_mut(s, target).expect("an open panel").rules_edit = TextEdit::new(text);
        save_rules(s, target);
        poll(s, 0.0, tx);
    });
}

fn strings(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| (*s).to_owned()).collect()
}

#[test]
fn custom_review_rules_are_one_list_for_every_panel_of_a_repository() {
    let repo = changed_repo();
    let mut rt = open_local(&repo);
    custom(&mut rt, &LOCAL);
    custom(&mut rt, &BRANCH);

    // Saved on one panel: the other one shows and sends them too.
    save(&mut rt, &LOCAL, "Every ledger call has a retry limit");
    let one = strings(&["Every ledger call has a retry limit"]);
    assert_eq!(rules(&rt, &BRANCH), (one.clone(), one.join("\n")));

    // Saving there adds to them rather than putting back what that panel read first.
    save(
        &mut rt,
        &BRANCH,
        "Every ledger call has a retry limit\nLog no keys",
    );
    let two = strings(&["Every ledger call has a retry limit", "Log no keys"]);
    assert_eq!(rules(&rt, &LOCAL), (two.clone(), two.join("\n")));

    // An unsaved edit stays in its editor; the saved list under it is the new one.
    rt.update(|s, _| {
        panel_mut(s, &LOCAL).expect("an open panel").rules_edit = TextEdit::new("Half a rule");
    });
    save(&mut rt, &BRANCH, "Log no keys");
    assert_eq!(
        rules(&rt, &LOCAL),
        (strings(&["Log no keys"]), "Half a rule".to_owned())
    );

    // A panel opened later starts from them.
    rt.update(|s, _| s.prs_ui.real.retain(|p| p.target != BRANCH));
    custom(&mut rt, &BRANCH);
    assert_eq!(
        rules(&rt, &BRANCH),
        (strings(&["Log no keys"]), "Log no keys".to_owned())
    );
}

/// The revision the local changes' panel read.
fn revision(rt: &Runtime<State>) -> Option<Revision> {
    panel(&rt.state, &LOCAL)
        .and_then(Panel::setup)
        .map(|s| s.revision.clone())
}

#[test]
fn ask_ai_follow_ups_after_the_change_moves_on_start_a_session_on_the_new_change() {
    let repo = changed_repo();
    let fake = Fake::new();
    let mut rt = tools_tab(&repo, &fake);
    press(&mut rt, "tools/method/ask");
    press(&mut rt, "tools/prompt/0");
    wait(&mut rt, "the first answer", |rt| shows(rt, "Answer 1"));
    let first = revision(&rt);
    assert!(first.is_some());

    // An edit: the panel reads the change again.
    fs::write(repo.root.join("a.rs"), "fn a() { retry(3); }\n").unwrap();
    rt.update(crate::local::refresh);
    settle(&mut rt);
    let start = Instant::now();
    while revision(&rt) == first || revision(&rt).is_none() {
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "the change is read again"
        );
        std::thread::sleep(Duration::from_millis(10));
        rt.frame(0.05);
    }

    // The walkthrough reloads for the new change; back to the tools.
    if rt.find("tools/ask").is_none() {
        press(&mut rt, "review/tab/tools");
    }
    press(&mut rt, "tools/prompt/2");
    wait(&mut rt, "the follow-up's answer", |rt| {
        panel(&rt.state, &LOCAL).is_some_and(|p| p.turns.len() == 2 && p.turns[1].answer.is_some())
    });
    assert_eq!(fake.runs(), 2, "a new session for the new change");
    let p = panel(&rt.state, &LOCAL).expect("the panel");
    assert_eq!(
        p.turns[0].answer.as_deref(),
        Some("Answer 1"),
        "the conversation is kept"
    );
    assert_eq!(
        p.turns[1].answer.as_deref(),
        Some("Answer 1"),
        "the new session's first turn"
    );
    assert!(
        fake.prompts().contains("The conversation so far"),
        "the new session carries the earlier turns"
    );
    assert!(fake.prompts().contains("retry(3)"), "and the new change");
}
