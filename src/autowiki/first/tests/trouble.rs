//! What gets in a run's way: a page that is there already, a host that goes, a disk that refuses, another window, and
//! presses in any order.

use super::*;
use crate::views::autowiki::{self as view, Mode, drafts};

fn count(fake: &Fake, title: &str) -> usize {
    fake.started().iter().filter(|t| *t == title).count()
}

/// The thread at work has ended, and the pages on disk have been read.
fn wait_idle(rt: &mut Runtime<State>) {
    wait(rt, "the end", |s| {
        s.autowiki.first_work.task.is_none() && !s.autowiki.busy()
    });
}

/// Numbers that look random and are the same every time.
fn numbers(seed: u64) -> impl FnMut(u64) -> u64 {
    let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    move |n| {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        (x >> 11) % n
    }
}

#[test]
fn a_dismissed_run_is_shown_as_it_was_left() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Fake::new(&["One", "Two", "Three"]);
    fake.fail(
        "Two",
        vec![error(JobErrorKind::InvalidOutput, "No usable answer.")],
    );
    let mut rt = generating(&fake, Some(dir.path()));
    wait_paused(&mut rt);
    rt.state.route = crate::state::Route::AutoWiki;
    rt.frame(0.1);
    // As `dismiss` does, with a thread that is a few frames late.
    let (send, done) = mpsc::channel();
    rt.update(|s, tx| {
        s.autowiki.first_work.task = Some(Task::Dismiss(done));
        s.autowiki.first = First::None;
        tx.request_poll();
    });
    rt.frame(0.1);
    rt.frame(0.1);
    send.send(run::dismiss(&store(dir.path()), 1)).unwrap();
    wait_idle(&mut rt);
    rt.frame(0.1);
    let shown = rt.state.autowiki_ui.last_run.clone().flatten().unwrap();
    assert_eq!(shown.pages.len(), 2, "without the page that failed");
    assert_eq!(*shown, on_disk(dir.path()));
}

#[test]
fn a_page_whose_title_is_taken_fails_without_a_job_however_often_it_is_tried() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Fake::held(&["One", "Two", "Three"]);
    let mut rt = generating(&fake, Some(dir.path()));
    settled("two jobs", || fake.started().len() == 2);
    store(dir.path()).create(&by_hand("three")).unwrap();
    fake.hold(false);
    let taken = PageState::Failed {
        why: "You already have a page named three.".into(),
    };
    assert_eq!(wait_paused(&mut rt).pages[2].state, taken);
    rt.update(resume);
    wait_idle(&mut rt);
    assert_eq!(paused(&rt.state).unwrap().pages[2].state, taken);
    assert_eq!(count(&fake, "Three"), 0);
}

#[test]
fn a_host_that_stays_away_pauses_the_run_after_one_try() {
    let titles = ["One", "Two", "Three", "Four", "Five", "Six"];
    let dir = tempfile::tempdir().unwrap();
    let fake = Fake::held(&titles);
    for title in titles {
        fake.fail(
            title,
            vec![error(JobErrorKind::Failed, "Lost connection to devbox.")],
        );
    }
    let mut rt = generating(&fake, Some(dir.path()));
    settled("two jobs", || fake.started().len() == 2);
    *fake.unreachable.lock().unwrap() = Some("Couldn't reach devbox.".into());
    fake.lost.store(true, Ordering::Release);
    let before = fake.seen(|s| s.connects);
    fake.hold(false);
    let record = wait_paused(&mut rt);
    assert_eq!(record.stopped.as_deref(), Some("Couldn't reach devbox."));
    assert!(record.pages.iter().all(|p| p.state == PageState::Waiting));
    assert_eq!(fake.seen(|s| s.connects) - before, 1);

    *fake.unreachable.lock().unwrap() = None;
    rt.update(resume);
    wait(&mut rt, "the wiki", |s| finished(s) || paused(s).is_some());
    rt.update(resume);
    wait(&mut rt, "the wiki", finished);
    assert_eq!(rt.state.autowiki.pages.len(), 6);
}

#[test]
fn quitting_doesnt_wait_for_the_copy_of_an_outline_nobody_saw() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Fake::new(&["One"]);
    let mut rt = window(&fake, Some(dir.path()));
    rt.update(plan);
    settled("the outline", || {
        rt.state.autowiki.first_work.threads.0.borrow()[0].is_finished()
    });
    // Its host doesn't answer.
    fake.stuck.store(true, Ordering::Release);
    let start = Instant::now();
    rt.state.autowiki.first_work.cancel();
    rt.state
        .autowiki
        .first_work
        .wait(start + Duration::from_millis(100));
    assert!(start.elapsed() < Duration::from_secs(5));
    fake.stuck.store(false, Ordering::Release);
    settled("the copy to go after all", || fake.copies() == 0);
}

#[cfg(unix)]
#[test]
fn a_run_that_cant_be_taken_over_says_why() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let fake = Fake::new(&["One", "Two"]);
    fake.fail(
        "Two",
        vec![error(JobErrorKind::InvalidOutput, "No usable answer.")],
    );
    let mut rt = generating(&fake, Some(dir.path()));
    wait_paused(&mut rt);
    let lock = folder(dir.path()).join("updates/1.lock");
    fs::set_permissions(&lock, fs::Permissions::from_mode(0o400)).unwrap();
    rt.update(resume);
    wait_idle(&mut rt);
    assert!(paused(&rt.state).is_some(), "it can be tried again");
    let says = "Couldn't go on with the wiki: Permission denied";
    assert!(toasted(&rt.state, says));
    rt.update(|s, _| dismiss(s));
    wait_idle(&mut rt);
    assert!(paused(&rt.state).is_some());
    let says = "Couldn't forget the missing pages: Permission denied";
    assert!(toasted(&rt.state, says));
}

#[test]
fn a_window_that_was_open_finds_the_run_in_another_before_it_plans() {
    let dir = tempfile::tempdir().unwrap();
    let (first, second) = (Fake::held(&["One", "Two"]), Fake::new(&["One", "Two"]));
    let mut late = window(&second, Some(dir.path()));
    let mut rt = generating(&first, Some(dir.path()));
    settled("two jobs", || first.started().len() == 2);
    late.update(plan);
    wait(&mut late, "the run in the first window", |s| {
        matches!(s.autowiki.first, First::Elsewhere(_))
    });
    assert!(second.seen(|s| s.plans.is_empty() && s.asked.is_empty()));
    // The pages it reads now are old by the time they land.
    late.state.autowiki.refresh();
    std::thread::sleep(Duration::from_millis(100));
    first.hold(false);
    wait(&mut rt, "the wiki", finished);
    wait(&mut late, "the wiki in the other window", finished);
    assert_eq!(late.state.autowiki.pages.len(), 2);
}

#[test]
fn generate_shows_the_wiki_another_window_stopped() {
    let dir = tempfile::tempdir().unwrap();
    let first = Fake::held(&["One", "Two", "Three"]);
    let (second, third) = (Fake::new(&["One", "Two", "Three"]), Fake::new(&["One"]));
    // One window has its pages on screen before the other begins, one only offers to propose them.
    let mut listed = window(&second, Some(dir.path()));
    outlined(&mut listed);
    let mut open = window(&third, Some(dir.path()));
    let mut rt = generating(&first, Some(dir.path()));
    settled("two jobs", || first.started().len() == 2);
    rt.update(|s, _| stop(s));
    let stopped = wait_paused(&mut rt);

    listed.update(generate);
    assert_eq!(wait_paused(&mut listed), stopped);
    assert!(second.started().is_empty());
    open.update(plan);
    assert_eq!(wait_paused(&mut open), stopped);
    assert!(third.seen(|s| s.plans.is_empty() && s.asked.is_empty()));

    first.hold(false);
    listed.update(resume);
    wait(&mut listed, "the wiki", finished);
    assert_eq!(listed.state.autowiki.pages.len(), 3);
    assert_eq!(second.started().len(), 3);
}

#[test]
fn a_wiki_dismissed_in_another_window_is_over_in_this_one_too() {
    for again in [resume as fn(&mut State, &mut _), |s, _| dismiss(s)] {
        let dir = tempfile::tempdir().unwrap();
        let fake = Fake::held(&["One", "Two"]);
        let mut rt = generating(&fake, Some(dir.path()));
        settled("two jobs", || fake.started().len() == 2);
        rt.update(|s, _| stop(s));
        wait_paused(&mut rt);
        let mut other = window(&fake, Some(dir.path()));
        other.update(|s, _| dismiss(s));
        wait(&mut other, "the record", |s| {
            s.autowiki.first_work.task.is_none()
        });
        let processed = folder(dir.path()).join("wiki.json");
        let newer = r#"{"version":1,"branch":"main","commit":"newer"}"#;
        fs::write(&processed, newer).unwrap();

        rt.update(again);
        wait(&mut rt, "what is saved", |s| {
            finished(s) && s.autowiki.first_work.task.is_none()
        });
        assert!(!toasted(&rt.state, "Your wiki is ready"));
        assert_eq!(fs::read_to_string(&processed).unwrap(), newer);
        assert_eq!(fake.started().len(), 2);
    }
}

#[cfg(unix)]
#[test]
fn the_setup_ends_as_confirmed_after_a_run_that_couldnt_be_saved() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    store(dir.path()).create(&by_hand("Mine")).unwrap();
    let updates = folder(dir.path()).join("updates");
    fs::create_dir(&updates).unwrap();
    let may = |mode| fs::set_permissions(&updates, fs::Permissions::from_mode(mode)).unwrap();
    let fake = Fake::new(&["Overview", "Testing"]);
    let mut rt = window(&fake, Some(dir.path()));
    outlined(&mut rt);
    proposed(&mut rt).rows[1].on = false;
    may(0o555);
    rt.update(generate);
    wait(&mut rt, "the outline again", |s| {
        matches!(s.autowiki.first, First::Planned(_))
    });
    assert!(toasted(&rt.state, "The wiki wasn't started"));
    may(0o755);
    proposed(&mut rt).rows[1].on = true;
    rt.update(generate);
    wait(&mut rt, "the wiki", finished);
    assert_eq!(titles(&rt.state), ["Mine", "Overview", "Testing"]);
    assert_eq!(store(dir.path()).setup().unwrap().off, []);
}

/// Nothing hangs, no page is written twice, and no copy or place among the jobs is left.
#[test]
fn any_order_of_presses_ends_well() {
    const TITLES: [&str; 4] = ["One", "Two", "Three", "Four"];
    for seed in 1..=4 {
        let mut next = numbers(seed);
        let dir = tempfile::tempdir().unwrap();
        let fake = Fake::held(&TITLES);
        for (title, kind) in TITLES.into_iter().zip([
            JobErrorKind::Failed,
            JobErrorKind::Limited,
            JobErrorKind::InvalidOutput,
        ]) {
            if next(3) == 0 {
                fake.fail(title, vec![error(kind, "No.")]);
            }
        }
        let mut rt = window(&fake, Some(dir.path()));
        for _ in 0..40 {
            match next(12) {
                0 | 1 => rt.update(plan),
                2 => rt.update(|s, _| drop_plan(s)),
                3 | 4 => rt.update(generate),
                5 => rt.update(|s, _| stop(s)),
                6 | 7 => rt.update(resume),
                8 if next(3) == 0 => rt.update(|s, _| dismiss(s)),
                8 | 9 => fake.hold(next(2) == 0),
                10 => fake.pass(),
                _ if next(2) == 0 => fake.lost.store(true, Ordering::Release),
                _ => {
                    // Another window deletes a page.
                    if let Some(page) = rt.state.autowiki.pages.first() {
                        let _ = store(dir.path()).delete(page.id, page.current().id);
                        rt.state.autowiki.refresh();
                    }
                }
            }
            for _ in 0..next(4) {
                rt.frame(0.1);
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        fake.hold(false);
        wait_idle(&mut rt);
        rt.update(|s, _| drop_plan(s));
        settled("the copies to go", || fake.copies() == 0);
        let slots = rt.state.local.slots.clone();
        settled("both places to be free", || {
            let two = (slots.first(), slots.first());
            two.0.is_some() && two.1.is_some()
        });
        slots.first_done();
        assert!(fake.seen(|s| s.most) <= MAX_RUNNING, "seed {seed}");
        let saved = store(dir.path()).load(Vec::new()).0;
        assert_eq!(rt.state.autowiki.pages.len(), saved.len(), "seed {seed}");
        let mut names = titles(&rt.state);
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), saved.len(), "seed {seed}: one of each");
    }
}

/// Every word typed is in a page, in its history, in a draft or in the open editor, whatever the disk, another window
/// and a run that saves pages do meanwhile.
#[test]
fn nothing_typed_is_lost_in_any_order() {
    let mut words = 0;
    for seed in 1..=4 {
        let mut next = numbers(seed);
        let dir = tempfile::tempdir().unwrap();
        let fake = Fake::held(&["One", "Two", "Three"]);
        let mut rt = generating(&fake, Some(dir.path()));
        rt.state.route = crate::state::Route::AutoWiki;
        rt.state.autowiki_ui.mode = Mode::Read;
        let (mut typed, mut stalled) = (Vec::new(), None);
        for step in 0..40 {
            match next(11) {
                0..=3 => {
                    if let Some(editor) = rt.state.autowiki_ui.editor.as_mut() {
                        let word = format!("w{seed}x{step}y");
                        editor.body.text.push_str(&format!("{word} "));
                        if editor.title.text.is_empty() {
                            editor.title.text = ["Mine", "Two", "Other"][next(3) as usize].into();
                        }
                        typed.push(word);
                    }
                }
                4 => rt.update(view::save),
                5 => rt.update(|s, tx| view::start_new(s, None, tx)),
                6 => {
                    let pages = &rt.state.autowiki.pages;
                    if !pages.is_empty() && rt.state.autowiki_ui.editor.is_none() {
                        let id = pages[next(pages.len() as u64) as usize].id;
                        rt.update(|s, tx| {
                            view::open_page(s, id);
                            view::start_edit(s, tx);
                        });
                    }
                }
                7 => {
                    stalled = match stalled {
                        Some(_) => None,
                        None => Some(rt.state.autowiki.stall()),
                    }
                }
                8 => fake.pass(),
                9 => {
                    let (store, theirs) = (store(dir.path()), by_hand("Theirs"));
                    let pages = store.load(Vec::new()).0;
                    if !pages.is_empty() {
                        let page = &pages[next(pages.len() as u64) as usize];
                        let text = Text {
                            title: page.title().into(),
                            body: "Theirs.\n".into(),
                            summary: String::new(),
                        };
                        let by = Signed {
                            name: theirs.current().author.clone(),
                            initials: theirs.current().author_initials.clone(),
                            at: 2,
                        };
                        let _ = store.change(page.id, page.current().id, |p| p.edit(text, by));
                    }
                }
                _ => {
                    if let Some(editor) = rt.state.autowiki_ui.editor.as_mut() {
                        editor.title.text = format!("Name {step}");
                    }
                }
            }
            for _ in 0..next(4) {
                rt.frame(0.4);
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        drop(stalled);
        drafts::flush(&mut rt.state);
        let mut kept = String::new();
        for part in ["pages", "drafts"] {
            let files = fs::read_dir(folder(dir.path()).join(part));
            for file in files.into_iter().flatten().flatten() {
                kept += &fs::read_to_string(file.path()).unwrap();
            }
        }
        if let Some(editor) = &rt.state.autowiki_ui.editor {
            kept += &editor.body.text;
        }
        let lost: Vec<_> = typed.iter().filter(|w| !kept.contains(*w)).collect();
        assert!(lost.is_empty(), "seed {seed}: {lost:?}");
        words += typed.len();
        fake.hold(false);
    }
    assert!(words > 10, "{words}");
}
