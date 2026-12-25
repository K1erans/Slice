//! No merge is passed over: what an update didn't look at stays behind, says so, and is looked at later.

use super::trouble::quit_slice;
use super::*;
use std::sync::atomic::Ordering;

fn no_answer() -> Vec<slice_core::job::JobError> {
    vec![error(JobErrorKind::InvalidOutput, "No usable answer.")]
}

pub(super) fn limit(rig: &Rig, pages: u32) {
    let limits = Limits {
        pages_per_update: pages,
        ..Limits::default()
    };
    store(rig.dir.path())
        .change_setup(|setup| setup.limits = limits)
        .unwrap();
}

#[test]
fn a_new_page_that_couldnt_be_written_is_written_by_the_next_update() {
    // It fails, or a person presses **Stop** while it is written.
    for stopped in [false, true] {
        let rig = Rig::new(&["One"]);
        rig.check("One", Check::NoChange);
        *rig.fake.create.lock().unwrap() = vec!["Webhooks".into()];
        rig.merge(&[HOUR]);
        rig.fake.hold(stopped);
        if !stopped {
            rig.fake.fail("Webhooks", no_answer());
        }
        let mut rt = rig.open();
        rig.refresh(&mut rt);
        if stopped {
            settled("the judge", || rig.judged() == 1);
            rig.fake.pass();
            settled("the page's job", || rig.fake.started().len() == 1);
            rt.update(|s, _| stop(s));
        }
        over(&mut rt);
        rig.fake.hold(false);
        assert!(rt.state.autowiki.updates.offers.is_empty());
        assert_eq!(rig.at("One"), "c2");

        // No page is behind any more, so nothing would lead the judge to it again.
        rig.fake.create.lock().unwrap().clear();
        rt.update(now);
        over(&mut rt);
        let offers = &rt.state.autowiki.updates.offers;
        assert_eq!(offers.len(), 1, "Try again tries it, stopped: {stopped}");
        assert_eq!(rig.processed(), "c2");
        rt.update(now);
        over(&mut rt);
        assert!(toasted(&rt.state, "up to date"));
        assert_eq!(rig.fake.started().len(), 2, "written once");
    }
}

#[test]
fn a_new_page_is_owed_until_an_update_gets_that_far_or_a_person_answers() {
    let rig = Rig::new(&["One"]);
    *rig.fake.create.lock().unwrap() = vec!["Webhooks".into(), "Queues".into()];
    rig.fake.fail("Webhooks", no_answer());
    rig.fake.fail("Queues", no_answer());
    rig.merge(&[HOUR]);
    let mut rt = rig.open();
    rig.refresh(&mut rt);
    over(&mut rt);
    rig.fake.create.lock().unwrap().clear();
    store(rig.dir.path()).create(&by_hand("Queues")).unwrap();
    // One update ends in the judge, a rebuild has no judge, and Slice closes during the judge of the next.
    rig.fake.fail("judge", no_answer());
    rt.update(now);
    over(&mut rt);
    rt.update(rebuild);
    over(&mut rt);
    let pages = rig.fake.started().len();
    rig.merge(&[HOUR]);
    rig.fake.hold(true);
    let judged = rig.judged();
    rig.refresh(&mut rt);
    settled("the judge", || rig.judged() == judged + 1);
    quit_slice(rt);
    rig.fake.hold(false);
    let mut rt = rig.open();
    rig.refresh(&mut rt);
    over(&mut rt);
    let offers = &rt.state.autowiki.updates.offers;
    let titles: Vec<&str> = offers.iter().map(|o| o.page.title()).collect();
    assert_eq!(titles, ["Webhooks"], "a person has made the other");
    assert_eq!(rig.fake.started()[pages..], ["Webhooks"]);
}

#[test]
fn an_offer_answered_during_the_update_isnt_offered_again() {
    let rig = Rig::new(&["One"]);
    *rig.fake.create.lock().unwrap() = vec!["Webhooks".into()];
    rig.merge(&[HOUR]);
    let mut rt = rig.open();
    rig.refresh(&mut rt);
    over(&mut rt);
    let id = rt.state.autowiki.updates.offers[0].id;
    rig.merge(&[HOUR]);
    rig.fake.hold(true);
    rig.refresh(&mut rt);
    settled("the judge", || rig.judged() == 2);
    rig.fake.pass();
    settled("the jobs", || rig.fake.started().len() == 2);
    rt.update(|s, tx| decline_page(s, id, None, tx));
    rig.fake.hold(false);
    over(&mut rt);
    rig.fake.create.lock().unwrap().clear();
    rt.update(now);
    over(&mut rt);
    assert!(toasted(&rt.state, "up to date"), "nothing is left to do");
    let offers = &rt.state.autowiki.updates.offers;
    assert!(offers.len() == 1 && offers[0].declined.is_some());
}

#[test]
fn a_page_accepted_after_a_later_update_says_it_is_behind() {
    let rig = Rig::new(&["One"]);
    *rig.fake.create.lock().unwrap() = vec!["Webhooks".into()];
    rig.merge(&[HOUR]);
    let mut rt = rig.open();
    rig.refresh(&mut rt);
    over(&mut rt);
    rig.fake.create.lock().unwrap().clear();
    rig.merge(&[HOUR]);
    rig.refresh(&mut rt);
    over(&mut rt);
    let id = rt.state.autowiki.updates.offers[0].id;
    rt.update(|s, tx| accept_page(s, id, tx));
    over(&mut rt);
    rig.cites("Webhooks", "src/3.rs");
    rt.state.autowiki.reload();
    assert_eq!(
        (rig.at("Webhooks"), rig.processed()),
        ("c2".into(), "c3".into())
    );
    rig.refresh(&mut rt);
    wait(&mut rt, "what merged since it was written", |s| {
        let page = s.autowiki.find("Webhooks").unwrap();
        s.autowiki.freshness(page) != Freshness::Current
    });
    assert!(behind(&rt, "Webhooks", &[3]));
    assert!(idle(&rt.state), "nobody asked for more jobs");
    rt.update(now);
    over(&mut rt);
    assert_eq!(rig.at("Webhooks"), "c3");
    assert_eq!(freshness(&rt, "Webhooks"), Freshness::Current);
}

#[test]
fn a_page_whose_proposal_went_stale_says_it_is_behind() {
    let rig = Rig::new(&["One"]);
    rig.cites("One", "src/2.rs");
    rig.typed("One", "Mine. One waits 5 seconds[^1].\n");
    rig.merge(&[HOUR]);
    let mut rt = rig.open();
    rig.refresh(&mut rt);
    over(&mut rt);
    assert!(rig.page("One").pending().is_some());
    assert_eq!(freshness(&rt, "One"), Freshness::Current);
    rig.typed("One", "Mine. One waits five seconds[^1].\n");
    rt.state.autowiki.reload();
    assert!(rt.state.autowiki.find("One").unwrap().stale());
    rig.refresh(&mut rt);
    wait(&mut rt, "what merged since", |s| {
        s.autowiki.freshness(s.autowiki.find("One").unwrap()) != Freshness::Current
    });
    assert!(behind(&rt, "One", &[2]));
}

#[test]
fn a_page_brought_back_from_the_archive_says_it_is_behind() {
    let rig = Rig::new(&["One", "Two"]);
    rig.cites("One", "src/3.rs");
    let one = rig.page("One").id;
    let archived = slice_core::wiki::Archived {
        reason: String::new(),
        by: "ana".into(),
        at: 5,
        before: None,
    };
    let store = store(rig.dir.path());
    store.revisit(one, |p| p.archived = Some(archived)).unwrap();
    rig.merge(&[HOUR, HOUR]);
    let mut rt = rig.open();
    rig.refresh(&mut rt);
    over(&mut rt);
    store.revisit(one, Page::unarchive).unwrap();
    rt.state.autowiki.reload();
    rig.refresh(&mut rt);
    wait(&mut rt, "what merged meanwhile", |s| {
        s.autowiki.freshness(s.autowiki.find("One").unwrap()) != Freshness::Current
    });
    assert!(behind(&rt, "One", &[3]), "not by the one it doesn't cite");
}

#[test]
fn a_commit_pushed_without_a_pull_request_leaves_a_page_behind_too() {
    let rig = Rig::new(&["One", "Two"]);
    rig.cites("One", "src/pushed.rs");
    rig.merge(&[60]);
    rig.hub.direct.lock().unwrap().push("src/pushed.rs".into());
    let mut rt = rig.open();
    rig.refresh(&mut rt);
    wait(&mut rt, "what merged", |s| {
        s.autowiki.updates.waiting.is_some()
    });
    let pushed = Freshness::Behind {
        prs: vec![],
        direct: true,
    };
    assert_eq!(freshness(&rt, "One"), pushed);
    assert_eq!(freshness(&rt, "Two"), Freshness::Current);
}

#[test]
fn a_rebuild_doesnt_take_a_page_made_by_hand_past_merges_nobody_compared_it_with() {
    let rig = Rig::new(&["One"]);
    let made = |title: &str| store(rig.dir.path()).create(&by_hand(title)).unwrap();
    made("Notes");
    made("Older");
    let older = rig.page("Older").id;
    rig.merge(&[HOUR]);
    let mut rt = rig.open();
    rig.refresh(&mut rt);
    over(&mut rt);
    store(rig.dir.path())
        .revisit(older, |p| p.baseline = Some("c1".into()))
        .unwrap();
    store(rig.dir.path())
        .revisit(rig.page("Notes").id, |p| p.baseline = None)
        .unwrap();
    rig.merge(&[HOUR]);
    rt.update(rebuild);
    over(&mut rt);
    assert_eq!(rig.at("One"), "c3");
    rig.merge(&[HOUR]);
    rt.update(now);
    over(&mut rt);
    let last = rig.fake.seen(|s| s.judged.last().unwrap().clone());
    let from = |title: &str| {
        let page = last.pages.iter().find(|p| p.title == title);
        page.unwrap().baseline.clone()
    };
    assert_eq!((from("Notes"), from("Older")), ("c2".into(), "c1".into()));
}

#[test]
fn a_page_made_by_hand_during_an_update_is_compared_by_the_next_one() {
    let rig = Rig::new(&["One"]);
    rig.merge(&[HOUR]);
    rig.fake.hold(true);
    let mut rt = rig.open();
    rig.refresh(&mut rt);
    settled("the judge", || rig.judged() == 1);
    store(rig.dir.path()).create(&by_hand("Notes")).unwrap();
    rig.fake.hold(false);
    over(&mut rt);
    assert_eq!(
        (rig.at("Notes"), rig.processed()),
        ("c1".into(), "c2".into())
    );
}

#[test]
fn text_typed_while_the_judge_reads_isnt_taken_for_judged() {
    let rig = Rig::new(&["One"]);
    rig.check("One", Check::NoChange);
    rig.typed("One", "Nothing about waiting.\n");
    rig.merge(&[HOUR]);
    rig.fake.hold(true);
    let mut rt = rig.open();
    rig.refresh(&mut rt);
    settled("the judge", || rig.judged() == 1);
    rig.typed("One", "It waits 5 seconds.\n");
    rig.fake.hold(false);
    over(&mut rt);
    assert_eq!((rig.at("One"), rig.processed()), ("c1".into(), "c2".into()));
    // The next one reads the text that is there now.
    rig.fake.hold(true);
    rt.update(now);
    settled("the judge", || rig.judged() == 2);
    rig.fake.hold(false);
    over(&mut rt);
    assert_eq!(rig.at("One"), "c2");
}

/// Its baseline goes back to before the merge that got it archived, which the judge didn't compare it with.
#[test]
fn a_page_brought_back_while_the_judge_reads_isnt_taken_for_judged() {
    for check in [Check::NoChange, Check::Change, Check::Archive] {
        let rig = Rig::new(&["One"]);
        rig.check("One", check);
        let one = rig.page("One").id;
        let store = store(rig.dir.path());
        rig.merge(&[HOUR, HOUR]);
        store
            .revisit(one, |p| p.baseline = Some("c2".into()))
            .unwrap();
        rig.fake.hold(true);
        let mut rt = rig.open();
        rig.refresh(&mut rt);
        settled("the judge", || rig.judged() == 1);
        // Archived and brought back, with the baseline from before.
        store
            .revisit(one, |p| p.baseline = Some("c1".into()))
            .unwrap();
        rig.fake.hold(false);
        over(&mut rt);
        assert_eq!(rig.at("One"), "c1", "{check:?}");
        assert!(rig.page("One").proposal.is_none(), "{check:?}");
    }
}

#[test]
fn an_interrupted_update_before_a_new_first_wiki_neither_spins_nor_blocks_the_next() {
    // Slice also died once while it made a run's file, or didn't.
    for leftover in [false, true] {
        let rig = Rig::new(&["One"]);
        rig.merge(&[HOUR]);
        rig.fake.hold(true);
        let mut rt = rig.open();
        rig.refresh(&mut rt);
        settled("the judge", || rig.judged() == 1);
        quit_slice(rt);
        let disk = store(rig.dir.path());
        if leftover {
            let updates = crate::autowiki::first::tests::folder(rig.dir.path()).join("updates");
            std::fs::write(updates.join("2.lock"), "").unwrap();
        } else {
            // Its pages were deleted and a new wiki written, at c2.
            let first = crate::autowiki::record::Record {
                started: 1,
                finished: Some(2),
                runner: record(1).runner,
                branch: "main".into(),
                commit: "c2".into(),
                pages: Vec::new(),
                jobs: Vec::new(),
                stopped: None,
            };
            drop(disk.new_run(&first).unwrap());
            disk.bring_to("main", "c2").unwrap();
        }
        rig.fake.hold(false);
        rig.merge(&[HOUR]);
        let mut rt = rig.open();
        rig.refresh(&mut rt);
        let (mut starts, mut was) = (0, false);
        for _ in 0..200 {
            rt.frame(0.1);
            std::thread::sleep(std::time::Duration::from_millis(2));
            let is = rt.state.autowiki.updates.running.is_some();
            starts += usize::from(is && !was);
            was = is;
        }
        over(&mut rt);
        assert!(starts <= 1, "{starts} starts, leftover: {leftover}");
        assert_eq!(rig.processed(), "c3", "leftover: {leftover}");
    }
}

#[test]
fn an_update_goes_on_where_the_clone_remembers_another_default_branch() {
    let rig = Rig::new(&["One"]);
    rig.merge(&[HOUR]);
    rig.fake.hold(true);
    let mut rt = rig.open();
    rig.refresh(&mut rt);
    settled("the judge", || rig.judged() == 1);
    quit_slice(rt);
    rig.fake.hold(false);
    *rig.fake.remembered.lock().unwrap() = Some("master".into());
    let mut rt = rig.open();
    rig.refresh(&mut rt);
    over(&mut rt);
    assert_eq!(rt.state.autowiki.updates.blocked, None);
    assert_eq!(rig.processed(), "c2");
}

#[test]
fn an_update_killed_before_its_record_said_finished_keeps_its_pull_requests() {
    let rig = Rig::new(&["One"]);
    rig.merge(&[HOUR]);
    let mut rt = rig.open();
    rig.refresh(&mut rt);
    over(&mut rt);
    drop(rt);
    // As it is on disk between `bring_to` and the last write of the record.
    let (file, mut attempt) = store(rig.dir.path()).claim_update(1).unwrap().unwrap();
    attempt.record.finished = None;
    attempt.plan = Some(slice_core::wiki::judge::Judged {
        pages: vec![],
        create: vec![],
        questions: vec![],
    });
    file.write_update(&attempt).unwrap();
    drop(file);
    let mut rt = rig.open();
    rig.refresh(&mut rt);
    over(&mut rt);
    let record = rig.records().remove(0).1;
    assert!(record.finished.is_some());
    assert_eq!((record.prs.len(), record.from.as_str()), (1, "c1"));
}

#[test]
fn an_update_that_goes_on_at_another_commit_still_says_what_it_did() {
    let rig = Rig::new(&["One", "Two"]);
    *rig.fake.create.lock().unwrap() = vec!["Webhooks".into()];
    rig.merge(&[HOUR]);
    rig.fake.hold(true);
    let mut rt = rig.open();
    rig.refresh(&mut rt);
    settled("the judge", || rig.judged() == 1);
    rig.fake.pass();
    settled("the edits", || rig.edited().len() == 2);
    rig.fake.pass();
    settled("a saved page", || {
        let saved = |o: &Outcome| matches!(o, Outcome::Saved { .. });
        rig.records()[0].1.count(saved) == 1
    });
    quit_slice(rt);
    let left = match rig.says("One").contains("8 seconds") {
        true => "Two",
        false => "One",
    };
    let checks = std::mem::take(&mut *rig.fake.checks.lock().unwrap());
    rig.check(left, checks[left]);
    // The commit it worked at isn't in the repository any more; the one the wiki is at is.
    rig.merge(&[HOUR]);
    rig.fake.rewritten.store(true, Ordering::Release);
    rig.fake.create.lock().unwrap().clear();
    rig.fake.hold(false);
    let mut rt = rig.open();
    rig.refresh(&mut rt);
    over(&mut rt);
    let record = rig.records().remove(0).1;
    assert_eq!((record.commit.as_str(), record.pages.len()), ("c3", 2));
    assert_eq!(record.count(|o| matches!(o, Outcome::Saved { .. })), 2);
    assert_eq!(rt.state.autowiki.updates.offers.len(), 1, "still owed");
}

/// A rebuild of three pages that ends after the first: Slice closes, a person stops it, or a usage limit does.
fn half_a_rebuild(rig: &Rig, ends: &str) {
    let mut rt = rig.open();
    rig.refresh(&mut rt);
    if ends == "limit" {
        let limit = error(JobErrorKind::Limited, "You've hit your limit.");
        rig.fake.fail("Three", vec![limit]);
    }
    rig.fake.hold(true);
    rt.update(rebuild);
    settled("two pages", || rig.fake.started().len() == 2);
    rig.fake.pass();
    settled("the third page", || rig.fake.started().len() == 3);
    match ends {
        "stop" => rt.update(|s, _| stop(s)),
        "limit" => rig.fake.hold(false),
        _ => return quit_slice(rt),
    }
    over(&mut rt);
    drop(rt);
}

#[test]
fn an_unfinished_rebuild_waits_for_a_person_however_it_ended() {
    for ends in ["quit", "stop", "limit"] {
        let rig = Rig::new(&["One", "Two", "Three"]);
        half_a_rebuild(&rig, ends);
        rig.fake.hold(false);
        rig.merge(&[HOUR]);
        let mut rt = rig.open();
        for _ in 0..2 {
            rig.refresh(&mut rt);
            over(&mut rt);
        }
        let updates = &rt.state.autowiki.updates;
        let (_, newest) = &updates.past[0];
        assert!(newest.rebuild && newest.finished.is_none(), "{ends}");
        assert_eq!(newest.stopped.is_some(), ends != "quit");
        assert_eq!((updates.past.len(), updates.due), (1, None), "{ends}");
        assert_eq!((rig.judged(), rig.fake.started().len()), (0, 3), "{ends}");

        rt.update(rebuild);
        over(&mut rt);
        let records = rig.records();
        let rebuilds = records.iter().filter(|(_, record)| record.rebuild);
        assert_eq!(rebuilds.count(), 1, "the same rebuild");
        assert!(records.last().unwrap().1.finished.is_some());
        assert_eq!(rig.processed(), "c2", "and the merges go on after it");
        for title in ["One", "Two", "Three"] {
            let pages = rig.page(title).revisions;
            assert_eq!(pages.len(), 2, "{title} is written once, {ends}");
        }
    }
}

#[test]
fn update_now_takes_the_place_of_an_unfinished_rebuild() {
    for ends in ["quit", "stop", "limit"] {
        let rig = Rig::new(&["One", "Two", "Three"]);
        half_a_rebuild(&rig, ends);
        rig.fake.hold(false);
        rig.merge(&[HOUR]);
        let mut rt = rig.open();
        rig.refresh(&mut rt);
        over(&mut rt);
        rt.update(now);
        over(&mut rt);
        assert_eq!(rig.processed(), "c2", "{ends}");
        rig.merge(&[HOUR]);
        rig.refresh(&mut rt);
        over(&mut rt);
        assert_eq!(rig.processed(), "c3", "automatic ones go on");
    }
}

#[test]
fn a_wiki_further_behind_than_slice_reads_still_gets_to_the_end() {
    let rig = Rig::new(&["One"]);
    *rig.hub.most.lock().unwrap() = Some(2);
    rig.fake.fail("judge", no_answer());
    rig.merge(&[9 * HOUR; 5]);
    let mut rt = rig.open();
    rig.refresh(&mut rt);
    over(&mut rt);
    assert!(rig.records()[0].1.stopped.is_some());
    rig.refresh(&mut rt);
    over(&mut rt);
    assert_eq!(rig.judged(), 1, "nothing new merged");
    // Not among the two pull requests that are read.
    rig.merge(&[HOUR]);
    rig.refresh(&mut rt);
    wait(&mut rt, "a time for the next", |s| {
        s.autowiki.updates.due.is_some()
    });
    let due = rt.state.autowiki.updates.due.unwrap();
    assert!((590..=600).contains(&(due - unix())), "{due}");
}

#[test]
fn a_default_branch_that_is_changed_back_goes_on() {
    let rig = Rig::new(&["One"]);
    rig.merge(&[60]);
    let mut rt = rig.open();
    rig.refresh(&mut rt);
    wait(&mut rt, "what merged", |s| {
        s.autowiki.updates.waiting.is_some()
    });
    let other = Head {
        branch: "trunk".into(),
        commit: "c2".into(),
    };
    rt.update(|s, tx| refreshed(s, Some(other), tx));
    rt.frame(0.1);
    assert_eq!(rt.state.autowiki.updates.blocked, Some(Block::Rewritten));
    rig.refresh(&mut rt);
    wait(&mut rt, "the old branch", |s| {
        s.autowiki.updates.blocked.is_none()
    });
    assert!(rt.state.autowiki.updates.waiting.is_some());
}

#[test]
fn the_window_that_ran_an_update_sees_another_go_on_with_it() {
    let rig = Rig::new(&["One", "Two"]);
    limit(&rig, 1);
    rig.merge(&[HOUR]);
    let mut a = rig.open();
    rig.refresh(&mut a);
    over(&mut a);
    let mut b = rig.open();
    rig.refresh(&mut b);
    over(&mut b);
    rig.fake.hold(true);
    b.update(go_on);
    settled("the edits", || rig.edited().len() == 2);
    a.state.autowiki.reload();
    a.frame(0.1);
    let updates = &a.state.autowiki.updates;
    let seen = (updates.elsewhere, updates.past.len());
    rig.fake.hold(false);
    over(&mut b);
    assert_eq!(seen, (true, 0));
}

struct Slow;

impl Merges for Slow {
    fn merged_since(&self, _: &str, _: &str, _: &str) -> Result<Since, String> {
        std::thread::sleep(std::time::Duration::from_secs(8));
        Err("slow".into())
    }
}

#[test]
fn quitting_doesnt_wait_for_a_read_from_github() {
    let rig = Rig::new(&["One"]);
    rig.merge(&[HOUR]);
    let mut rt = rig.open();
    rt.state.autowiki.updates.work.merges = Some(Arc::new(Slow));
    rig.refresh(&mut rt);
    let start = std::time::Instant::now();
    quit_slice(rt);
    let took = start.elapsed();
    assert!(took.as_secs_f32() < 2.0, "quitting took {took:?}");
}

#[test]
fn answering_an_offer_says_what_came_of_it() {
    let rig = Rig::new(&["One"]);
    *rig.fake.create.lock().unwrap() = vec!["Webhooks".into(), "Queues".into(), "Jobs".into()];
    rig.merge(&[HOUR]);
    let mut rt = rig.open();
    rig.refresh(&mut rt);
    over(&mut rt);
    let offers = &rt.state.autowiki.updates.offers;
    let ids: Vec<PageId> = offers.iter().map(|o| o.id).collect();
    let [jobs, queues, webhooks] = ids[..] else {
        panic!("three offers")
    };
    store(rig.dir.path()).create(&by_hand("jobs")).unwrap();
    // One after the other, before any is on disk.
    rt.update(|s, tx| accept_page(s, jobs, tx));
    rt.update(|s, tx| accept_page(s, webhooks, tx));
    rt.update(|s, tx| decline_page(s, queues, None, tx));
    over(&mut rt);
    for words in [
        "You already have a page named jobs.",
        "Added Webhooks",
        "Rejected the page Queues",
    ] {
        assert!(toasted(&rt.state, words), "{words}");
    }
}

#[test]
fn an_offer_declined_while_pages_are_edited_stays_declined() {
    let rig = Rig::new(&["One", "Two"]);
    *rig.fake.create.lock().unwrap() = vec!["Webhooks".into()];
    rig.merge(&[HOUR]);
    let mut rt = rig.open();
    rig.refresh(&mut rt);
    over(&mut rt);
    let id = rt.state.autowiki.updates.offers[0].id;
    rig.typed("One", "One waits 5 seconds.\n");
    rig.typed("Two", "Two waits 5 seconds.\n");
    rig.merge(&[HOUR]);
    rig.fake.hold(true);
    let edits = rig.edited().len();
    rig.refresh(&mut rt);
    settled("the judge", || rig.judged() == 2);
    rig.fake.pass();
    settled("the edits", || rig.edited().len() == edits + 2);
    rt.update(|s, tx| decline_page(s, id, None, tx));
    settled("the refusal", || {
        store(rig.dir.path()).offers()[0].declined.is_some()
    });
    rig.fake.hold(false);
    over(&mut rt);
    let offers = store(rig.dir.path()).offers();
    assert!(offers.len() == 1 && offers[0].declined.is_some());
    assert_eq!(rig.fake.started().len(), 1, "nor is it written again");
    let created = &rig.records()[0].1.created;
    assert_eq!(created[0].outcome, Outcome::TurnedDown);
}

#[test]
fn an_archive_refused_while_the_judge_reads_isnt_offered_again() {
    let rig = Rig::new(&["One"]);
    rig.check("One", Check::Archive);
    rig.merge(&[HOUR]);
    let mut rt = rig.open();
    rig.refresh(&mut rt);
    over(&mut rt);
    let page = rig.page("One");
    let seen = page.proposal.clone().unwrap();
    rig.merge(&[HOUR]);
    rig.fake.hold(true);
    rig.refresh(&mut rt);
    settled("the judge", || rig.judged() == 2);
    let refuse = |p: &mut Page| assert!(p.reject(&seen, None, "ana", unix()));
    store(rig.dir.path()).revisit(page.id, refuse).unwrap();
    rig.fake.hold(false);
    over(&mut rt);
    assert_eq!(rig.page("One").proposal, None);
    let record = rig.records().remove(0).1;
    assert_eq!(outcomes(&record), [("One", &Outcome::TurnedDown)]);
    // The judge took the page for one to archive, so what merged is still to be compared with it.
    assert_eq!((rig.at("One"), rig.processed()), ("c2".into(), "c3".into()));
}

#[test]
fn a_copy_that_lags_behind_github_is_tried_again_later() {
    let rig = Rig::new(&["One"]);
    rig.merge(&[HOUR]);
    *rig.fake.commit.lock().unwrap() = "c1".into();
    let mut rt = rig.open();
    rig.refresh(&mut rt);
    let copies = || rig.fake.seen(|s| s.asked.len());
    let frames = |rt: &mut Runtime<State>| {
        for _ in 0..50 {
            rt.frame(0.1);
            std::thread::sleep(std::time::Duration::from_millis(3));
        }
    };
    frames(&mut rt);
    assert_eq!(copies(), 1);
    // A person needn't wait.
    rt.update(now);
    frames(&mut rt);
    assert!((2..=3).contains(&copies()), "{}", copies());
    // By itself, once the copy has it, though nothing else merged.
    *rig.fake.commit.lock().unwrap() = "c2".into();
    rt.state.autowiki.updates.work.a_while_later();
    rig.refresh(&mut rt);
    over(&mut rt);
    assert_eq!(rig.processed(), "c2");
    assert_eq!(rt.state.autowiki.updates.blocked, None);
}

#[test]
fn a_page_settled_just_before_slice_died_isnt_called_failed() {
    let rig = Rig::new(&["One"]);
    rig.typed("One", "Mine, nothing about waiting.\n");
    rig.merge(&[HOUR]);
    rig.fake.hold(true);
    let mut rt = rig.open();
    rig.refresh(&mut rt);
    settled("the judge", || rig.judged() == 1);
    rig.fake.pass();
    settled("the edit", || rig.edited().len() == 1);
    quit_slice(rt);
    // The page was settled; the record doesn't say so.
    let id = rig.page("One").id;
    store(rig.dir.path())
        .revisit(id, |p| p.baseline = Some("c2".into()))
        .unwrap();
    rig.fake.hold(false);
    let mut rt = rig.open();
    rig.refresh(&mut rt);
    over(&mut rt);
    assert_eq!(freshness(&rt, "One"), Freshness::Current);
    let record = rig.records().remove(0).1;
    assert_eq!(outcomes(&record), [("One", &Outcome::Unchanged)]);
    assert_eq!(rig.edited().len(), 1, "no job runs again");
}

#[test]
fn the_judge_is_told_of_the_new_pages_that_are_owed() {
    let rig = Rig::new(&["One"]);
    rig.check("One", Check::NoChange);
    *rig.fake.create.lock().unwrap() = vec!["Webhooks".into()];
    rig.fake.fail("Webhooks", no_answer());
    rig.merge(&[HOUR]);
    let mut rt = rig.open();
    rig.refresh(&mut rt);
    over(&mut rt);
    rig.fake.create.lock().unwrap().clear();
    rig.merge(&[HOUR]);
    rig.refresh(&mut rt);
    over(&mut rt);
    let told = rig.fake.seen(|s| s.judged.last().unwrap().declined.clone());
    let titles: Vec<&str> = told.iter().map(|page| page.title.as_str()).collect();
    assert_eq!(titles, ["Webhooks"]);
    let offers = store(rig.dir.path()).offers();
    assert_eq!(offers[0].page.title(), "Webhooks");
}
