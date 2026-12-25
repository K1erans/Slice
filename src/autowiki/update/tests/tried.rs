//! A question a person added that an edit job found nothing to change for: it goes on waiting, and updates nobody asked
//! for don't pay to look again until there is a reason to.

use super::nothing_lost::limit;
use super::trouble::quit_slice;
use super::*;
use crate::autowiki::custom::{add_custom_question, remove_custom_question};
use crate::views::autowiki::updates::{Standing, standing};
use slice_core::wiki::write::{Removed, RemovedWhy};

const ASKED: &str = "Is it said?";

/// One page that says nothing the stand-in would change, with [`ASKED`] waiting. The judge lists it only when told to.
fn waiting() -> Rig {
    let rig = Rig::new(&["One"]);
    quiet(&rig, "One");
    adds(&rig, "One", ASKED);
    rig
}

fn quiet(rig: &Rig, title: &str) {
    rig.fake.checks.lock().unwrap().remove(title);
    let id = rig.page(title).id;
    store(rig.dir.path())
        .revisit(id, |p| {
            p.revisions.last_mut().unwrap().body = "Nothing about it.\n".into();
        })
        .unwrap();
}

/// A person adds `question` in another window.
fn adds(rig: &Rig, title: &str, question: &str) {
    let id = rig.page(title).id;
    store(rig.dir.path())
        .revisit(id, |p| {
            p.questions.push(Question::Own(question.into()));
            p.unanswered.push(question.into());
        })
        .unwrap();
}

fn merges(rig: &Rig, rt: &mut Runtime<State>) {
    rig.merge(&[HOUR]);
    rig.refresh(rt);
    over(rt);
}

fn waits(rig: &Rig) -> Vec<String> {
    rig.page("One").unanswered
}

/// Why the last edit job was started, as it was told.
fn told(rig: &Rig) -> String {
    rig.fake.seen(|s| s.revised.last().unwrap().reason.clone())
}

#[test]
fn unrelated_merges_look_once_and_a_person_may_always_ask_again() {
    let rig = waiting();
    let mut rt = rig.open();
    let mut edits = Vec::new();
    for _ in 0..5 {
        merges(&rig, &mut rt);
        edits.push(rig.edited().len());
    }
    // Nothing merged since.
    for _ in 0..3 {
        rt.update(now);
        over(&mut rt);
        edits.push(rig.edited().len());
    }
    assert_eq!(edits, [1, 1, 1, 1, 1, 2, 3, 4]);
    assert_eq!(waits(&rig), [ASKED]);
    assert_eq!((rig.at("One").as_str(), rig.judged()), ("c6", 5));
}

#[test]
fn what_was_tried_outlives_a_restart() {
    let rig = waiting();
    for _ in 0..3 {
        let mut rt = rig.open();
        merges(&rig, &mut rt);
        quit_slice(rt);
    }
    assert_eq!((rig.edited().len(), waits(&rig)), (1, vec![ASKED.into()]));
}

#[test]
fn a_page_whose_sources_changed_is_asked_again_even_if_the_judge_finds_it_right() {
    let rig = waiting();
    let mut rt = rig.open();
    merges(&rig, &mut rt);
    for (check, edits) in [(Check::NoChange, 2), (Check::Change, 3)] {
        rig.check("One", check);
        merges(&rig, &mut rt);
        assert_eq!(rig.edited().len(), edits, "{check:?}");
        assert!(told(&rig).contains(ASKED), "{}", told(&rig));
    }
    rig.fake.checks.lock().unwrap().clear();
    merges(&rig, &mut rt);
    assert_eq!((rig.edited().len(), waits(&rig)), (3, vec![ASKED.into()]));
}

#[test]
fn an_edit_that_failed_or_was_stopped_is_tried_again() {
    for stopped in [false, true] {
        let rig = waiting();
        let mut rt = rig.open();
        if stopped {
            rig.fake.hold(true);
            rig.merge(&[HOUR]);
            rig.refresh(&mut rt);
            settled("the judge", || rig.judged() == 1);
            rig.fake.pass();
            settled("the edit", || rig.edited().len() == 1);
            rt.update(|s, _| stop(s));
            over(&mut rt);
            rig.fake.hold(false);
        } else {
            let failure = error(JobErrorKind::InvalidOutput, "No usable answer.");
            rig.fake.fail("One", vec![failure]);
            merges(&rig, &mut rt);
        }
        assert_eq!((rig.edited().len(), waits(&rig).len()), (1, 1));
        merges(&rig, &mut rt);
        assert_eq!(rig.edited().len(), 2, "stopped: {stopped}");
        merges(&rig, &mut rt);
        assert_eq!(rig.edited().len(), 2, "stopped: {stopped}");
    }
}

#[test]
fn asking_again_and_getting_no_result_leaves_the_question_to_the_next_update() {
    for stopped in [false, true] {
        let rig = waiting();
        let mut rt = rig.open();
        merges(&rig, &mut rt);
        assert!(!rig.page("One").untried());
        if stopped {
            rig.fake.hold(true);
            rt.update(now);
            settled("the edit", || rig.edited().len() == 2);
            rt.update(|s, _| stop(s));
            over(&mut rt);
            rig.fake.hold(false);
        } else {
            let failure = error(JobErrorKind::InvalidOutput, "No usable answer.");
            rig.fake.fail("One", vec![failure]);
            rt.update(now);
            over(&mut rt);
        }
        assert_eq!((rig.edited().len(), waits(&rig).len()), (2, 1));
        for _ in 0..2 {
            merges(&rig, &mut rt);
            assert_eq!(rig.edited().len(), 3, "stopped: {stopped}");
        }
    }
}

#[test]
fn a_question_added_during_the_edit_is_asked_by_the_next_update() {
    let rig = waiting();
    rig.fake.hold(true);
    let mut rt = rig.open();
    rig.merge(&[HOUR]);
    rig.refresh(&mut rt);
    settled("the judge", || rig.judged() == 1);
    rig.fake.pass();
    settled("the edit", || rig.edited().len() == 1);
    adds(&rig, "One", "Second?");
    rig.fake.hold(false);
    over(&mut rt);
    for _ in 0..2 {
        assert_eq!(waits(&rig), [ASKED, "Second?"]);
        merges(&rig, &mut rt);
        assert_eq!(rig.edited().len(), 2);
    }
    assert!(told(&rig).contains("Second?"), "{}", told(&rig));
}

#[test]
fn a_question_added_while_the_update_waits_for_a_person_is_asked_by_the_next_one() {
    let rig = Rig::new(&["One", "Two"]);
    quiet(&rig, "One");
    adds(&rig, "One", ASKED);
    limit(&rig, 1);
    let mut rt = rig.open();
    merges(&rig, &mut rt);
    assert!(rig.records()[0].1.waits.is_some());
    // What the edit job will be asked is settled, but it hasn't read the page.
    adds(&rig, "One", "Second?");
    rt.update(go_on);
    over(&mut rt);
    let one = |rig: &Rig| rig.edited().iter().filter(|t| *t == "One").count();
    assert_eq!((one(&rig), waits(&rig).len()), (1, 2));
    rig.fake.checks.lock().unwrap().clear();
    merges(&rig, &mut rt);
    assert_eq!(one(&rig), 2);
    assert!(told(&rig).contains("Second?"), "{}", told(&rig));
}

#[test]
fn another_question_starts_a_new_try() {
    let rig = waiting();
    let mut rt = rig.open();
    merges(&rig, &mut rt);
    adds(&rig, "One", "Second?");
    for _ in 0..2 {
        merges(&rig, &mut rt);
        assert_eq!(rig.edited().len(), 2);
        assert!(told(&rig).contains("Second?"), "{}", told(&rig));
    }
}

#[test]
fn a_question_removed_and_added_again_is_asked_again() {
    for again in [ASKED, "IS IT SAID?"] {
        let rig = waiting();
        let mut rt = rig.open();
        merges(&rig, &mut rt);
        rt.update(|s, tx| remove_custom_question(s, "One", "is it said?", tx));
        over(&mut rt);
        assert!(waits(&rig).is_empty());
        let id = rig.page("One").id;
        rt.update(|s, tx| {
            add_custom_question(s, "Engineering", "One", again, Some(id), by("kk"), tx).unwrap();
        });
        over(&mut rt);
        for _ in 0..2 {
            merges(&rig, &mut rt);
            assert_eq!((rig.edited().len(), waits(&rig).len()), (2, 1), "{again}");
        }
    }
}

#[test]
fn capitals_dont_make_a_tried_question_new() {
    let rig = waiting();
    let mut rt = rig.open();
    merges(&rig, &mut rt);
    let id = rig.page("One").id;
    store(rig.dir.path())
        .revisit(id, |p| p.unanswered = vec!["IS IT SAID?".into()])
        .unwrap();
    merges(&rig, &mut rt);
    assert_eq!(rig.edited().len(), 1);
}

#[test]
fn a_change_for_another_reason_names_the_question_too() {
    let rig = Rig::new(&["One"]);
    adds(&rig, "One", ASKED);
    let mut rt = rig.open();
    merges(&rig, &mut rt);
    assert_eq!(rig.edited().len(), 1);
    let told = told(&rig);
    assert!(
        told.contains("It says 5 seconds.") && told.contains(ASKED),
        "{told}"
    );
}

#[test]
fn an_answer_that_the_checks_took_out_or_a_person_rejected_before_is_none() {
    for turned_down in [false, true] {
        let rig = waiting();
        if turned_down {
            *rig.fake.turned_down.lock().unwrap() = 1;
        } else {
            rig.fake.removed.lock().unwrap().push(Removed {
                sentence: "It is said for speed.".into(),
                instead: String::new(),
                why: RemovedWhy::ReasonNotStated,
            });
        }
        let mut rt = rig.open();
        for _ in 0..2 {
            merges(&rig, &mut rt);
            assert_eq!((rig.edited().len(), waits(&rig)), (1, vec![ASKED.into()]));
        }
    }
}

#[test]
fn edits_that_leave_the_text_as_it_was_are_no_answer_either() {
    let rig = Rig::new(&["One"]);
    rig.typed("One", "Mine. One waits 5 seconds.\n");
    adds(&rig, "One", ASKED);
    rig.fake.checks.lock().unwrap().clear();
    *rig.fake.instead.lock().unwrap() = "5 seconds".into();
    let mut rt = rig.open();
    for _ in 0..2 {
        merges(&rig, &mut rt);
        assert_eq!((rig.edited().len(), waits(&rig)), (1, vec![ASKED.into()]));
    }
}

#[test]
fn a_tried_page_doesnt_count_towards_the_limit() {
    let rig = Rig::new(&["One", "Two"]);
    quiet(&rig, "One");
    adds(&rig, "One", ASKED);
    limit(&rig, 1);
    let mut rt = rig.open();
    rig.fake.checks.lock().unwrap().clear();
    merges(&rig, &mut rt);
    rig.check("Two", Check::Change);
    merges(&rig, &mut rt);
    assert!(rig.records()[0].1.waits.is_none());
    assert_eq!(rig.edited(), ["One", "Two"]);
    assert_eq!(rig.says("Two"), "Two waits 8 seconds.\n");
}

#[test]
fn a_copy_that_lags_behind_github_doesnt_pay_to_look_again() {
    let rig = waiting();
    let mut rt = rig.open();
    merges(&rig, &mut rt);
    rig.merge(&[HOUR]);
    *rig.fake.commit.lock().unwrap() = "c2".into();
    rig.refresh(&mut rt);
    over(&mut rt);
    assert_eq!((rig.processed().as_str(), rig.edited().len()), ("c2", 1));
}

#[test]
fn nothing_says_that_the_wiki_is_current_while_a_tried_question_waits() {
    let rig = waiting();
    let mut rt = rig.open();
    rt.update(|s, _| {
        s.route = crate::state::Route::AutoWiki;
        crate::views::autowiki::updates::show(s);
    });
    merges(&rig, &mut rt);
    let says = |rt: &Runtime<State>, words: &str| {
        let all = rt.elements();
        let mut said = all.iter().filter(|e| !e.exiting);
        said.any(|e| e.text.as_deref().is_some_and(|t| t.contains(words)))
    };
    for asked in [false, true] {
        if asked {
            rt.update(now);
            over(&mut rt);
            assert!(toasted(&rt.state, "a question still waits"));
            assert!(!toasted(&rt.state, "up to date"));
        }
        // What merged since is read again before anything is said.
        rig.refresh(&mut rt);
        wait(&mut rt, "the look", |s| {
            matches!(standing(s), Standing::Current)
        });
        rt.frame(0.1);
        assert!(says(&rt, "1 page waiting for answers"));
        assert!(says(&rt, "AutoWiki looked and changed nothing."));
        assert!(!says(&rt, "New custom questions were added"));
        assert!(!says(&rt, "The wiki is current"));
        assert!(rt.find("autowiki/updates/now").is_some());
        let foot = rt.elements();
        let foot = foot
            .iter()
            .find(|e| e.key.as_deref() == Some("autowiki/updates/open"));
        assert_eq!(
            foot.unwrap().label.as_deref(),
            Some("Updates: 1 page waiting")
        );
    }
    adds(&rig, "One", "Second?");
    rt.state.autowiki.refresh();
    over(&mut rt);
    assert!(says(&rt, "New custom questions were added"));
}
