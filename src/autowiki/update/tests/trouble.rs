//! What gets in an update's way: Slice quitting, limits, other windows, rewritten history, GitHub and the disk.

use super::*;
use crate::autowiki::first::tests::folder;
use slice_core::wiki::plan::Outline;
use std::fs;
use std::sync::atomic::Ordering;

/// Slice dies: its threads end, and nothing more is written.
pub(super) fn quit_slice(mut rt: Runtime<State>) {
    super::super::quit(&mut rt.state);
    drop(rt);
}

#[test]
fn slice_can_quit_during_each_stage_and_goes_on_without_doing_anything_twice() {
    // How many jobs end before Slice quits: none (the judge is at work), the judge, and one page too.
    for ended in 0..3 {
        let rig = Rig::new(&["One", "Two", "Three"]);
        *rig.fake.create.lock().unwrap() = vec!["Webhooks".into()];
        rig.merge(&[HOUR]);
        rig.fake.hold(true);
        let mut rt = rig.open();
        rig.refresh(&mut rt);
        settled("the judge", || rig.judged() == 1);
        for n in 0..ended {
            rig.fake.pass();
            settled("the next jobs", || rig.edited().len() == 2 + n);
        }
        quit_slice(rt);
        assert_eq!(rig.processed(), "c1");
        let before = rig.records().remove(0).1;
        assert!(before.finished.is_none() && before.stopped.is_none());

        // Something else merges before it opens again.
        rig.merge(&[60]);
        rig.fake.hold(false);
        let done = before.count(|o| matches!(o, Outcome::Saved { .. }));
        assert_eq!(done, usize::from(ended == 2));
        let mut rt = rig.open();
        rig.refresh(&mut rt);
        over(&mut rt);
        assert_eq!(rig.judged(), if ended == 0 { 2 } else { 1 });
        let records = rig.records();
        assert_eq!(records.len(), 1, "the same update");
        let starts = store(rig.dir.path()).saved().unasked.len();
        assert_eq!(starts, 2, "both count towards the day's limit");
        assert!(records[0].1.finished.is_some());
        assert_eq!(rig.processed(), "c2");
        for title in ["One", "Two", "Three"] {
            let page = rig.page(title);
            assert_eq!(page.revisions.len(), 2, "{title} after {ended}");
            assert!(page.body().contains("8 seconds"));
        }
        assert_eq!(rt.state.autowiki.updates.offers.len(), 1);
    }
}

#[test]
fn a_page_saved_just_before_slice_died_isnt_changed_again() {
    let rig = Rig::new(&["One", "Two"]);
    rig.merge(&[HOUR]);
    rig.fake.hold(true);
    let mut rt = rig.open();
    rig.refresh(&mut rt);
    settled("the judge", || rig.judged() == 1);
    rig.fake.pass();
    settled("the edits", || rig.edited().len() == 2);
    quit_slice(rt);
    let one = rig.page("One");
    store(rig.dir.path())
        .revisit(one.id, |p| {
            let edits = slice_core::wiki::Edits {
                changes: vec![change("5 seconds", "8 seconds")],
                ..Default::default()
            };
            p.settle("c2", Default::default());
            assert!(p.revise(edits, "", by("AutoWiki"), written("c2", &[2])));
        })
        .unwrap();
    rig.fake.hold(false);
    let mut rt = rig.open();
    rig.refresh(&mut rt);
    over(&mut rt);
    assert_eq!(rig.edited().iter().filter(|t| *t == "One").count(), 1);
    let record = rig.records().remove(0).1;
    assert!(matches!(
        record.pages[0].outcome,
        Outcome::Saved { revision: 2, .. }
    ));
    assert_eq!(rig.page("One").revisions.len(), 2);
}

#[test]
fn a_usage_limit_half_way_keeps_what_is_done_and_waits_for_the_next_merge() {
    let rig = Rig::new(&["One", "Two", "Three"]);
    let limit = "Claude Code is over its usage limit.";
    rig.fake
        .fail("Two", vec![error(JobErrorKind::Limited, limit)]);
    rig.merge(&[HOUR]);
    rig.fake.hold(true);
    let mut rt = rig.open();
    rig.refresh(&mut rt);
    settled("the judge", || rig.judged() == 1);
    rig.fake.pass();
    settled("two edits", || rig.edited().len() == 2);
    rig.fake.hold(false);
    over(&mut rt);
    let record = rig.records().remove(0).1;
    assert_eq!(record.stopped.as_deref(), Some(limit));
    assert!(record.finished.is_none());
    assert_eq!((rig.at("Two"), rig.processed()), ("c1".into(), "c1".into()));

    drop(rt);
    let mut rt = rig.open();
    rig.refresh(&mut rt);
    over(&mut rt);
    assert_eq!(rig.judged(), 1, "not by itself");
    rig.merge(&[HOUR]);
    rig.refresh(&mut rt);
    over(&mut rt);
    assert_eq!((rig.judged(), rig.processed().as_str()), (2, "c3"));
    for title in ["One", "Two", "Three"] {
        assert_eq!(rig.page(title).revisions.len(), 2, "{title}");
    }
}

#[test]
fn stop_keeps_the_finished_pages_and_nothing_starts_again_by_itself() {
    let rig = Rig::new(&["One", "Two"]);
    rig.merge(&[HOUR]);
    rig.fake.hold(true);
    let mut rt = rig.open();
    rig.refresh(&mut rt);
    settled("the judge", || rig.judged() == 1);
    rig.fake.pass();
    settled("the edits", || rig.edited().len() == 2);
    rig.fake.pass();
    settled("a saved page", || {
        rig.records()[0]
            .1
            .count(|o| matches!(o, Outcome::Saved { .. }))
            == 1
    });
    rt.update(|s, _| stop(s));
    over(&mut rt);
    rig.refresh(&mut rt);
    over(&mut rt);
    assert_eq!(rig.judged(), 1);
    assert!(rig.records()[0].1.stopped.is_some());
    rig.fake.hold(false);
    rt.update(now);
    over(&mut rt);
    let records = rig.records();
    assert_eq!(records.len(), 2);
    assert_eq!(rig.edited().len(), 3, "only the page that was left");
    assert_eq!(rig.processed(), "c2");
}

#[test]
fn of_two_windows_one_updates_and_the_other_follows() {
    let rig = Rig::new(&["One", "Two"]);
    rig.merge(&[HOUR]);
    rig.fake.hold(true);
    let (mut a, mut b) = (rig.open(), rig.open());
    rig.refresh(&mut a);
    rig.refresh(&mut b);
    settled("the judge", || rig.judged() == 1);
    let mut both = |what: &str, done: &dyn Fn(&State, &State) -> bool| {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while !done(&a.state, &b.state) {
            if std::time::Instant::now() >= until {
                let say = |s: &State| {
                    let u = &s.autowiki.updates;
                    format!(
                        "{} {} {} {:?} {:?} {}",
                        idle(s),
                        u.elsewhere,
                        u.past.len(),
                        u.due,
                        u.blocked,
                        s.autowiki.busy()
                    )
                };
                panic!(
                    "stuck waiting for {what}: {} / {}",
                    say(&a.state),
                    say(&b.state)
                );
            }
            std::thread::sleep(std::time::Duration::from_millis(3));
            a.frame(0.1);
            b.frame(0.1);
        }
    };
    let elsewhere = |s: &State| s.autowiki.updates.elsewhere;
    both("one to follow", &|a, b| elsewhere(a) != elsewhere(b));
    rig.fake.hold(false);
    both("both to be done", &|a, b| {
        [a, b].iter().all(|s| {
            let updates = &s.autowiki.updates;
            idle(s) && !updates.elsewhere && updates.past.len() == 1
        })
    });
    assert_eq!((rig.judged(), rig.edited().len()), (1, 2));
    rig.refresh(&mut a);
    rig.refresh(&mut b);
    over(&mut a);
    over(&mut b);
    assert_eq!(rig.records().len(), 1);
}

#[test]
fn an_update_and_a_first_wiki_never_run_together() {
    let rig = Rig::new(&["One"]);
    let store = store(rig.dir.path());
    let attempt = |record| Attempt {
        record,
        plan: None,
        again: Vec::new(),
        judged: Default::default(),
        owed: Vec::new(),
    };
    let (n, held) = store.start_update(&attempt(record(5)), 0).unwrap().unwrap();
    assert!(
        store
            .start_update(&attempt(record(6)), n)
            .unwrap()
            .is_none()
    );
    let first = crate::autowiki::record::Record {
        started: 1,
        finished: None,
        runner: record(1).runner,
        branch: "main".into(),
        commit: "c1".into(),
        pages: Vec::new(),
        jobs: Vec::new(),
        stopped: None,
    };
    assert!(matches!(store.new_run(&first), Err(Refusal::Failed(_))));
    drop(held);
    assert!(store.last_run().is_none(), "an update is no first wiki");
    drop(store.new_run(&first).unwrap());
    assert_eq!(store.last_run().unwrap().n, 2);
    assert_eq!(store.saved().past[0].0, 1);
    assert!(
        store.claim_update(1).unwrap().is_none(),
        "not the newest run"
    );
}

#[test]
fn github_or_the_repository_away_is_no_attempt() {
    let rig = Rig::new(&["One"]);
    rig.merge(&[HOUR]);
    *rig.hub.trouble.lock().unwrap() = Some("GitHub can't be reached.".into());
    let mut rt = rig.open();
    rig.refresh(&mut rt);
    let blocked = |why: &str| Some(Block::Trouble(why.into()));
    wait(&mut rt, "the trouble", |s| {
        s.autowiki.updates.blocked.is_some()
    });
    let updates = &rt.state.autowiki.updates;
    assert_eq!(updates.blocked, blocked("GitHub can't be reached."));
    rig.refresh(&mut rt);
    rig.refresh(&mut rt);
    assert_eq!(
        rig.hub.asked.lock().unwrap().len(),
        1,
        "not at every refresh"
    );
    drop(rt);

    *rig.hub.trouble.lock().unwrap() = None;
    *rig.fake.unreachable.lock().unwrap() = Some("Couldn't reach devbox.".into());
    let mut rt = rig.open();
    rig.refresh(&mut rt);
    wait(&mut rt, "the trouble", |s| {
        s.autowiki.updates.blocked.is_some()
    });
    assert_eq!(
        rt.state.autowiki.updates.blocked,
        blocked("Couldn't reach devbox.")
    );
    let connects = rig.fake.seen(|s| s.connects);
    for _ in 0..5 {
        rt.frame(1.0);
    }
    assert_eq!(rig.fake.seen(|s| s.connects), connects);
    assert!(rig.records().is_empty() && rig.judged() == 0);
    *rig.fake.unreachable.lock().unwrap() = None;
    rt.update(now);
    over(&mut rt);
    assert_eq!(rig.processed(), "c2");
    assert_eq!(rt.state.autowiki.updates.blocked, None);
}

#[test]
fn a_failed_update_isnt_said_for_ever_when_none_will_be_tried() {
    let rig = Rig::new(&["One"]);
    let mut rt = rig.open();
    rt.update(|s, tx| pause(s, true, tx));
    over(&mut rt);
    rig.merge(&[HOUR]);
    rig.refresh(&mut rt);
    *rig.fake.unreachable.lock().unwrap() = Some("Couldn't reach devbox.".into());
    rt.update(now);
    over(&mut rt);
    assert!(rt.state.autowiki.updates.blocked.is_some());
    rt.state.autowiki.updates.work.a_while_later();
    rig.refresh(&mut rt);
    assert_eq!(rt.state.autowiki.updates.blocked, None);
}

#[test]
fn rewritten_history_waits_for_a_person_and_a_rebuild_asks_about_their_pages() {
    let rig = Rig::new(&["One", "Two"]);
    rig.typed("Two", "Mine.\n");
    store(rig.dir.path()).create(&by_hand("Notes")).unwrap();
    rig.merge(&[HOUR]);
    *rig.hub.first.lock().unwrap() = 2;
    let mut rt = rig.open();
    rig.refresh(&mut rt);
    wait(&mut rt, "the block", |s| {
        s.autowiki.updates.blocked.is_some()
    });
    let updates = &rt.state.autowiki.updates;
    assert_eq!(
        (&updates.blocked, updates.due),
        (&Some(Block::Rewritten), None)
    );
    assert!(cannot_start(&rt.state).is_some());
    assert_eq!(cannot_rebuild(&rt.state), None, "the way out stays open");
    rt.update(now);
    over(&mut rt);
    assert!(rig.records().is_empty() && rig.fake.started().is_empty());

    rt.update(rebuild);
    over(&mut rt);
    assert_eq!(rig.says("One"), "About One.\n");
    let two = rig.page("Two");
    assert_eq!(
        (two.body(), two.proposed_body().as_deref()),
        ("Mine.\n", Some("About Two.\n"))
    );
    assert_eq!(rig.says("Notes"), "Mine.\n");
    assert_eq!(
        ["One", "Two", "Notes"].map(|t| rig.at(t)),
        ["c2", "c2", "c2"]
    );
    assert!(rig.records()[0].1.rebuild);
    assert_eq!((rig.processed().as_str(), rig.judged()), ("c2", 0));
    rig.refresh(&mut rt);
    rt.frame(0.1);
    assert_eq!(rt.state.autowiki.updates.blocked, None);
}

#[test]
fn a_page_whose_baseline_is_lost_fails_and_offers_a_rebuild() {
    let rig = Rig::new(&["One", "Two"]);
    rig.check("One", Check::Lost);
    rig.merge(&[HOUR]);
    let mut rt = rig.open();
    rig.refresh(&mut rt);
    over(&mut rt);
    assert_eq!((rig.at("One"), rig.at("Two")), ("c1".into(), "c2".into()));
    assert_eq!(rt.state.autowiki.updates.blocked, Some(Block::Rewritten));
    assert!(cannot_start(&rt.state).is_none(), "the others go on");
}

#[test]
fn a_renamed_default_branch_counts_as_rewritten() {
    let rig = Rig::new(&["One"]);
    store(rig.dir.path()).bring_to("master", "c1").unwrap();
    rig.merge(&[HOUR]);
    let mut rt = rig.open();
    rig.refresh(&mut rt);
    assert_eq!(rt.state.autowiki.updates.blocked, Some(Block::Rewritten));
    assert!(idle(&rt.state) && rig.hub.asked.lock().unwrap().is_empty());
}

#[test]
fn paused_and_manual_wikis_are_followed_but_never_updated() {
    let rig = Rig::new(&["One"]);
    let mut rt = rig.open();
    rt.update(|s, tx| pause(s, true, tx));
    over(&mut rt);
    drop(rt);
    rig.merge(&[HOUR]);
    let mut rt = rig.open();
    rig.refresh(&mut rt);
    wait(&mut rt, "what merged", |s| {
        s.autowiki.updates.waiting.is_some()
    });
    rt.frame(0.1);
    assert!(rt.state.autowiki.updates.processed.as_ref().unwrap().paused);
    assert!(active(&rt.state) && idle(&rt.state));
    assert_eq!(rt.state.autowiki.updates.due, None);
    // An update that a person asks for leaves it paused.
    rt.update(now);
    over(&mut rt);
    assert_eq!(store(rig.dir.path()).processed().unwrap().commit, "c2");
    assert!(store(rig.dir.path()).processed().unwrap().paused);
    let manual = Settings {
        when: When::Manual,
        ..Settings::default()
    };
    rt.update(|s, tx| {
        pause(s, false, tx);
        set(s, manual, tx);
    });
    over(&mut rt);
    rig.merge(&[HOUR]);
    rig.refresh(&mut rt);
    over(&mut rt);
    assert_eq!(rig.records().len(), 1);
}

#[test]
fn a_damaged_update_is_set_aside_and_its_number_isnt_used_again() {
    let rig = Rig::new(&["One"]);
    rig.merge(&[HOUR]);
    let mut rt = rig.open();
    rig.refresh(&mut rt);
    over(&mut rt);
    drop(rt);
    let updates = folder(rig.dir.path()).join("updates");
    fs::write(updates.join("1.json"), br#"{"version":2,"started":"#).unwrap();
    fs::write(folder(rig.dir.path()).join("wiki.json"), "no").unwrap();
    let mut rt = rig.open();
    rig.refresh(&mut rt);
    over(&mut rt);
    assert!(updates.join("1.json.bad").exists());
    assert!(folder(rig.dir.path()).join("wiki.json.bad").exists());
    assert!(rt.state.autowiki.updates.past.is_empty());
    assert_eq!(rt.state.autowiki.pages.len(), 1);
    assert!(
        cannot_start(&rt.state).is_some(),
        "nothing says where it is"
    );
    rt.update(rebuild);
    over(&mut rt);
    assert_eq!(rig.records()[0].0, 2);
    assert!(cannot_start(&rt.state).is_none());
}

#[test]
fn a_lost_wiki_file_is_made_again_from_the_last_update_and_a_damaged_one_pauses() {
    let rig = Rig::new(&["One"]);
    rig.merge(&[HOUR]);
    let mut rt = rig.open();
    rig.refresh(&mut rt);
    over(&mut rt);
    let path = folder(rig.dir.path()).join("wiki.json");
    fs::remove_file(&path).unwrap();
    let store = store(rig.dir.path());
    let found = store.processed().unwrap();
    assert_eq!((found.commit.as_str(), found.paused), ("c2", false));
    fs::write(&path, "{").unwrap();
    for _ in 0..2 {
        let found = store.processed().unwrap();
        assert_eq!((found.commit.as_str(), found.paused), ("c2", true));
    }
}

#[test]
fn a_setup_file_that_needs_fixing_stops_updates_and_isnt_overwritten() {
    let rig = Rig::new(&["One"]);
    let path = folder(rig.dir.path()).join("setup.yml");
    fs::write(&path, "version: 1\nupdates: hourly\n").unwrap();
    rig.merge(&[HOUR]);
    let mut rt = rig.open();
    rig.refresh(&mut rt);
    over(&mut rt);
    let blocked = &rt.state.autowiki.updates.blocked;
    assert!(matches!(blocked, Some(Block::Trouble(why)) if why.contains("needs fixing")));
    rt.update(|s, tx| set(s, Settings::default(), tx));
    over(&mut rt);
    assert!(toasted(&rt.state, "couldn't save"));
    assert!(fs::read_to_string(&path).unwrap().contains("hourly"));
    fs::remove_file(&path).unwrap();
    rig.refresh(&mut rt);
    wait(&mut rt, "the update", |s| {
        s.autowiki.updates.past.len() == 1
    });
    over(&mut rt);
    assert_eq!(rig.processed(), "c2");
}

#[test]
fn a_slice_from_before_updates_leaves_their_files_alone() {
    let rig = Rig::new(&["One"]);
    rig.merge(&[HOUR]);
    let mut rt = rig.open();
    rig.refresh(&mut rt);
    over(&mut rt);
    let path = folder(rig.dir.path()).join("updates/1.json");
    let file: serde_json::Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    // It reads the version first, and takes one above 1 for a newer Slice's file.
    assert_eq!(file["version"], 2);
}

#[test]
fn a_demo_or_another_repositorys_inbox_starts_nothing() {
    let rig = Rig::new(&["One"]);
    rig.merge(&[HOUR]);
    let mut rt = window(&rig.fake, Some(rig.dir.path()));
    rig.refresh(&mut rt);
    assert!(!active(&rt.state) && cannot_start(&rt.state).is_some());
    let mut rt = window(&rig.fake, None);
    rt.state.autowiki.updates.work.merges = Some(rig.hub.clone());
    rig.refresh(&mut rt);
    rt.update(now);
    rt.update(rebuild);
    assert!(!active(&rt.state) && idle(&rt.state));
    assert_eq!(rig.judged(), 0);
    let nothing: Result<Outline, _> = rig.fake.outline.lock().unwrap().clone();
    assert!(nothing.unwrap().pages.is_empty());
    assert!(!rig.fake.hold.load(Ordering::Acquire));
}

#[test]
fn a_page_ahead_of_what_the_inbox_saw_is_current() {
    let rig = Rig::new(&["One", "Two"]);
    rig.merge(&[60]);
    let seen = rig.hub.head();
    // One more merges before the update makes its copy, and the update stops after its first page.
    rig.merge(&[30]);
    store(rig.dir.path())
        .revisit(rig.page("One").id, |p| p.baseline = Some("c3".into()))
        .unwrap();
    let mut rt = rig.open();
    rt.update(|s, tx| refreshed(s, Some(seen), tx));
    wait(&mut rt, "what merged", |s| {
        s.autowiki.updates.waiting.is_some()
    });
    assert_eq!(freshness(&rt, "One"), Freshness::Current);
}
