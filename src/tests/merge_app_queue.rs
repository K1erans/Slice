//! The merge App in the live queue headless (AM-33 to AM-35): the status line (or Set up merge App), Pause this
//! repository and Pause everything, the paused banner with Resume, the last pause or resume's error, and the App's
//! decision log in the History panel. State is set by hand (`auto_merge::live_scenes`); reading the server is the
//! merge App model's job, so no test here presses a control that would start one.
use super::*;
use crate::merge_app::{Reading, Sending};
use crate::state::SettingsTab;
use crate::views::pull_requests::auto_merge::live::app::SHOWN;
use crate::views::pull_requests::auto_merge::live_scenes as scenes;
use slice_core::merge_app::{Entry, Event, Pauser};

fn open(scene: impl FnOnce(&mut State)) -> Runtime<State> {
    let mut rt = app();
    rt.set_viewport((1440., 900.), 1.);
    rt.update(|s, _| scene(s));
    run(&mut rt, 0.3);
    rt
}

fn has(rt: &Runtime<State>, key: &str) -> bool {
    rt.elements()
        .iter()
        .any(|e| !e.exiting && e.key.as_deref() == Some(key))
}

fn texts(rt: &Runtime<State>) -> Vec<String> {
    rt.elements()
        .into_iter()
        .filter(|e| !e.exiting)
        .filter_map(|e| e.text)
        .collect()
}

fn shows(rt: &Runtime<State>, words: &str) -> bool {
    texts(rt).iter().any(|t| t.contains(words))
}

/// Every text inside the element keyed `key`, in tree order.
fn texts_in(rt: &Runtime<State>, key: &str) -> Vec<String> {
    let all = rt.elements();
    let inside = |mut i: usize| loop {
        if all[i].key.as_deref() == Some(key) {
            return true;
        }
        match all[i].parent {
            Some(p) => i = p,
            None => return false,
        }
    };
    (0..all.len())
        .filter(|&i| !all[i].exiting && inside(i))
        .filter_map(|i| all[i].text.clone())
        .collect()
}

fn help(rt: &Runtime<State>, key: &str) -> Option<String> {
    rt.elements()
        .into_iter()
        .find(|e| !e.exiting && e.key.as_deref() == Some(key))
        .and_then(|e| e.help)
}

fn top(rt: &Runtime<State>, key: &str) -> f32 {
    rt.elements()
        .into_iter()
        .find(|e| !e.exiting && e.key.as_deref() == Some(key))
        .unwrap_or_else(|| panic!("{key} is on screen"))
        .rect[1]
}

fn with_status(st: slice_core::merge_app::Status) -> impl FnOnce(&mut State) {
    move |s| scenes::with_app(s, Some(scenes::read(st)))
}

fn with_log(log: Vec<Entry>) -> impl FnOnce(&mut State) {
    move |s| {
        scenes::app_log(s);
        s.merge_apps.logs.insert(
            (scenes::set_up().app, "acme/slice".into()),
            scenes::read(log),
        );
    }
}

fn entry(ago: i64, event: Event) -> Entry {
    Entry {
        at: scenes::NOW - ago,
        repo: "acme/slice".into(),
        pr: Some(1482),
        head: None,
        event,
    }
}

const PAUSES: [&str; 2] = ["queue/app/pause", "queue/app/pause-all"];

// --- The status line ---

#[test]
fn without_an_app_for_the_owner_the_line_offers_set_up_merge_app_in_settings() {
    let mut rt = open(scenes::app_none);
    assert!(has(&rt, "queue/app/setup"));
    assert!(shows(&rt, "No merge App runs for acme"));
    for key in PAUSES
        .iter()
        .chain(&["queue/app/history", "queue/app/paused"])
    {
        assert!(!has(&rt, key), "{key} needs an App");
    }
    rt.click("queue/app/setup");
    run(&mut rt, 0.1);
    assert_eq!(rt.state.route, Route::Settings(SettingsTab::ServerApps));
}

#[test]
fn an_app_for_another_owner_doesnt_serve_this_repository() {
    let rt = open(|s| {
        scenes::app_running(s);
        s.merge_apps.list[0].owner = "someone-else".into();
    });
    assert!(has(&rt, "queue/app/setup"));
    assert!(!has(&rt, "queue/app/pause"));
}

#[test]
fn the_owner_matches_whatever_its_case() {
    let rt = open(|s| {
        scenes::app_running(s);
        s.merge_apps.list[0].owner = "ACME".into();
    });
    assert!(!has(&rt, "queue/app/setup"));
    assert!(has(&rt, "queue/app/pause"));
}

#[test]
fn a_running_app_shows_its_status_sentence_and_both_pause_buttons() {
    let rt = open(scenes::app_running);
    let sentence = scenes::status().sentence("devbox");
    assert_eq!(texts_in(&rt, "queue/app/status"), vec![sentence]);
    for key in PAUSES.iter().chain(&["queue/app/history"]) {
        assert!(has(&rt, key), "{key}");
    }
    assert!(
        !has(&rt, "queue/app/paused"),
        "no banner while nothing is paused"
    );
    assert!(!has(&rt, "queue/app/send-error"));
}

#[test]
fn a_stopped_app_shows_its_sentence() {
    let rt = open(scenes::app_stopped);
    let mut st = scenes::status();
    st.service = slice_core::merge_app::Service::Stopped;
    st.last_poll = Some(scenes::NOW - 1_500);
    st.last_error = Some("GitHub's rate limit is used up until 14:05.".into());
    assert_eq!(
        texts_in(&rt, "queue/app/status"),
        vec![st.sentence("devbox")]
    );
}

#[test]
fn before_the_first_read_answers_the_line_says_it_is_reading_and_offers_no_pause() {
    for reading in [None, Some(Reading::Loading)] {
        let rt = open(|s| scenes::with_app(s, reading));
        assert_eq!(
            texts_in(&rt, "queue/app/status"),
            vec!["Merge App on devbox: reading its status".to_owned()]
        );
        for key in PAUSES {
            assert!(!has(&rt, key), "{key} waits for the status");
        }
        assert!(has(&rt, "queue/app/history"));
    }
}

#[test]
fn a_failed_read_shows_its_sentence_trimmed_and_offers_no_pause() {
    let rt = open(|s| {
        scenes::with_app(
            s,
            Some(Reading::Failed(
                "  The merge App isn't installed on devbox.\n".into(),
            )),
        )
    });
    assert_eq!(
        texts_in(&rt, "queue/app/status"),
        vec!["The merge App isn't installed on devbox.".to_owned()]
    );
    for key in PAUSES {
        assert!(!has(&rt, key));
    }
}

#[test]
fn a_very_long_sentence_wraps_inside_the_window() {
    let mut rt = open(|s| {
        scenes::with_app(s, Some(Reading::Failed("ssh said no. ".repeat(80))));
    });
    rt.set_viewport((960., 600.), 1.);
    run(&mut rt, 0.2);
    let all = rt.elements();
    let line = all
        .iter()
        .find(|e| e.key.as_deref() == Some("queue/app/status"))
        .unwrap();
    assert!(line.rect[0] + line.rect[2] <= 960.5, "{:?}", line.rect);
}

// --- Pause, resume and the banner ---

#[test]
fn a_paused_repository_shows_who_and_when_with_resume_and_hides_its_pause_button() {
    let rt = open(scenes::app_paused);
    assert!(has(&rt, "queue/app/paused"));
    assert!(shows(&rt, "Auto-merge is paused for acme/slice"));
    assert!(shows(&rt, "kk paused it 5 min ago."));
    assert!(has(&rt, "queue/app/resume"));
    assert!(!has(&rt, "queue/app/pause"));
    assert!(
        has(&rt, "queue/app/pause-all"),
        "everything can still be paused"
    );
}

#[test]
fn a_pause_that_keeps_updating_branches_says_so_in_the_banner() {
    let rt = open(scenes::app_paused_updating);
    assert!(shows(&rt, "Auto-merge is paused for acme/slice"));
    assert!(shows(
        &rt,
        "kk paused it 5 min ago. The merge App doesn't merge until someone resumes it, but it still brings \
         branches up to date."
    ));
    let off = open(scenes::app_paused);
    assert!(!shows(&off, "still brings branches up to date"));
}

#[test]
fn the_keep_updating_branches_switch_starts_off_and_sets_the_next_pause() {
    let mut rt = open(scenes::app_running);
    assert!(has(&rt, "queue/app/keep-updating"));
    let app = scenes::set_up().app;
    assert!(!rt.state.merge_apps.keeps_updating_branches(&app));
    rt.click("queue/app/keep-updating/switch");
    run(&mut rt, 0.1);
    assert!(rt.state.merge_apps.keeps_updating_branches(&app));
    let everything = open(|s| {
        scenes::app_running(s);
        let app = scenes::set_up().app;
        let Some(Reading::Read { value: st, .. }) = s.merge_apps.status.get_mut(&app) else {
            unreachable!()
        };
        st.pause.all = Some(Pauser {
            by: "kk".into(),
            at: scenes::NOW,
            keep_updating_branches: false,
        });
    });
    assert!(
        !has(&everything, "queue/app/keep-updating"),
        "no switch while there's nothing left to pause"
    );
}

#[test]
fn a_pause_matches_the_repository_whatever_its_case() {
    let mut st = scenes::status();
    st.pause.repos.insert(
        "ACME/Slice".into(),
        Pauser {
            by: "  priya ".into(),
            at: scenes::NOW - 7_200,
            keep_updating_branches: false,
        },
    );
    let rt = open(with_status(st));
    assert!(has(&rt, "queue/app/resume"));
    assert!(shows(&rt, "priya paused it 2 hours ago."));
}

#[test]
fn another_repositorys_pause_doesnt_show_here() {
    let mut st = scenes::status();
    st.pause.repos.insert(
        "acme/other".into(),
        Pauser {
            by: "kk".into(),
            at: scenes::NOW,
            keep_updating_branches: false,
        },
    );
    let rt = open(with_status(st));
    assert!(!has(&rt, "queue/app/paused"));
    assert!(has(&rt, "queue/app/pause"));
}

#[test]
fn when_everything_is_paused_the_banner_offers_resume_everything_and_no_pause_shows() {
    let mut st = scenes::status();
    st.pause.all = Some(Pauser {
        by: "sam".into(),
        at: scenes::NOW - 30,
        keep_updating_branches: false,
    });
    st.pause.repos.insert(
        "acme/slice".into(),
        Pauser {
            by: "kk".into(),
            at: scenes::NOW - 300,
            keep_updating_branches: false,
        },
    );
    let rt = open(with_status(st));
    assert!(shows(&rt, "Auto-merge is paused for every repository"));
    assert!(
        shows(&rt, "sam paused it just now."),
        "everything's pauser comes first"
    );
    assert!(has(&rt, "queue/app/resume-all"));
    assert!(!has(&rt, "queue/app/resume"));
    for key in PAUSES {
        assert!(!has(&rt, key));
    }
}

#[test]
fn while_a_pause_or_resume_is_on_its_way_every_button_waits() {
    for (scene, keys) in [
        (scenes::app_running as fn(&mut State), &PAUSES[..]),
        (
            scenes::app_paused,
            &["queue/app/pause-all", "queue/app/resume"][..],
        ),
    ] {
        let mut rt = open(|s| {
            scene(s);
            s.merge_apps.sending = Some(Sending {
                app: scenes::set_up().app,
                repo: Some("acme/slice".into()),
                pause: true,
            });
        });
        assert!(shows(&rt, "Pausing this repository"));
        for key in keys {
            assert_eq!(
                help(&rt, key).as_deref(),
                Some("A pause or resume is on its way."),
                "{key}"
            );
            // Disabled: the click never reaches MergeApps (whose pause isn't built in this lane).
            rt.click(key);
            run(&mut rt, 0.1);
        }
    }
}

#[test]
fn without_a_github_login_no_pause_or_resume_can_be_pressed() {
    for (scene, keys) in [
        (scenes::app_running as fn(&mut State), &PAUSES[..]),
        (
            scenes::app_paused,
            &["queue/app/pause-all", "queue/app/resume"][..],
        ),
    ] {
        let mut rt = open(|s| {
            scene(s);
            s.github.live.as_mut().unwrap().repo.login = String::new();
        });
        for key in keys {
            assert_eq!(
                help(&rt, key).as_deref(),
                Some("Connect GitHub first: the merge App records who paused or resumed it."),
                "{key}"
            );
            rt.click(key);
            run(&mut rt, 0.1);
            assert!(rt.state.merge_apps.sending.is_none(), "{key}");
            assert!(rt.state.merge_apps.send_error.is_none(), "{key}");
        }
    }
}

#[test]
fn the_last_pause_or_resume_error_shows_near_the_buttons() {
    let rt = open(|s| {
        scenes::app_running(s);
        s.merge_apps.send_error = Some("  devbox didn't answer. Try again.\n".into());
    });
    assert_eq!(
        texts_in(&rt, "queue/app/send-error"),
        vec!["devbox didn't answer. Try again.".to_owned()]
    );
    let gap = top(&rt, "queue/app/send-error") - top(&rt, "queue/app/pause");
    assert!((0.0..60.0).contains(&gap), "under the buttons: {gap}");
}

// --- History ---

#[test]
fn the_history_panel_lists_the_log_newest_first() {
    let rt = open(scenes::app_log);
    let log = scenes::log();
    for i in 0..log.len() {
        assert!(has(&rt, &format!("queue/log/{i}")), "entry {i}");
    }
    assert!(!has(&rt, &format!("queue/log/{}", log.len())));
    assert!(texts_in(&rt, "queue/log/0")[0].contains("502 Bad Gateway"));
    let last = texts_in(&rt, &format!("queue/log/{}", log.len() - 1));
    assert_eq!(last[0], "#1479 is Waiting: Waiting for ci / test to finish");
    assert!(
        last[1].contains("2 hours ago") && last[1].contains("Reviewed changes"),
        "{last:?}"
    );
    for words in [
        "Merged #1490 (squash).",
        "#1490 is Ready.",
        "Asked GitHub to update #1475's branch.",
        "kk paused this repository.",
        "kk resumed this repository.",
        "GitHub refused to merge #1471: Pull request is not mergeable",
    ] {
        assert!(shows(&rt, words), "{words}");
    }
    assert!(top(&rt, "queue/log/0") < top(&rt, "queue/log/1"));
}

#[test]
fn each_kind_of_entry_reads_plainly_even_when_padded_empty_or_unknown() {
    let mut everything = entry(0, Event::Pause { by: " kk ".into() });
    everything.repo = slice_core::merge_app::EVERY_REPO.into();
    everything.pr = None;
    let log = vec![
        entry(
            0,
            Event::Verdict {
                verdict: "blocked".into(),
                rule: Some("  ".into()),
                reasons: vec!["   ".into(), "  Merge conflicts  ".into()],
            },
        ),
        entry(
            0,
            Event::Verdict {
                verdict: "none".into(),
                rule: None,
                reasons: vec![],
            },
        ),
        entry(
            0,
            Event::Verdict {
                verdict: "sideways".into(),
                rule: None,
                reasons: vec![],
            },
        ),
        entry(
            0,
            Event::Merge {
                method: "squash".into(),
                outcome: "head_moved".into(),
                message: String::new(),
                met: Vec::new(),
            },
        ),
        entry(
            0,
            Event::Merge {
                method: "squash".into(),
                outcome: "cancelled".into(),
                message: String::new(),
                met: Vec::new(),
            },
        ),
        entry(
            0,
            Event::Merge {
                method: "merge".into(),
                outcome: "failed".into(),
                message: "   ".into(),
                met: Vec::new(),
            },
        ),
        entry(
            0,
            Event::UpdateBranch {
                outcome: "refused".into(),
                message: "Branch is protected.".into(),
            },
        ),
        entry(
            0,
            Event::Error {
                message: "\n".into(),
            },
        ),
        everything,
    ];
    let rt = open(with_log(log));
    for words in [
        "#1482 is Blocked: Merge conflicts",
        "No merge rule applies to #1482.",
        "#1482 couldn't be judged (sideways).",
        "Didn't merge #1482: new commits arrived. It's judged again.",
        "Didn't merge #1482: auto-merge is paused.",
        "Merging #1482 failed.",
        "Couldn't update #1482's branch: Branch is protected.",
        "Error.",
        "kk paused everything.",
    ] {
        assert!(
            shows(&rt, words),
            "{words}: {:?}",
            texts_in(&rt, "queue/log")
        );
    }
}

#[test]
fn duplicate_entries_both_show() {
    let e = entry(60, Event::Resume { by: "kk".into() });
    let rt = open(with_log(vec![e.clone(), e]));
    assert!(has(&rt, "queue/log/0") && has(&rt, "queue/log/1"));
    assert!(!has(&rt, "queue/log/2"));
}

#[test]
fn a_huge_log_shows_only_its_newest_entries() {
    let log: Vec<Entry> = (0..5_000)
        .map(|i| {
            let mut e = entry(5_000 - i, Event::Resume { by: "kk".into() });
            e.pr = Some(i as u64);
            e.event = Event::Verdict {
                verdict: "ready".into(),
                rule: None,
                reasons: vec![],
            };
            e
        })
        .collect();
    let rt = open(with_log(log));
    assert!(has(&rt, &format!("queue/log/{}", SHOWN - 1)));
    assert!(!has(&rt, &format!("queue/log/{SHOWN}")));
    assert_eq!(texts_in(&rt, "queue/log/0")[0], "#4999 is Ready.");
}

#[test]
fn the_history_panel_says_when_the_log_is_empty_loading_or_failed() {
    for (reading, key, words) in [
        (
            Some(scenes::read(vec![])),
            "queue/log/empty",
            "Nothing yet. Verdict changes, merges, branch updates and pauses show here.",
        ),
        (
            Some(Reading::Loading),
            "queue/log/loading",
            "Reading the history from devbox",
        ),
        (None, "queue/log/loading", "Reading the history from devbox"),
        (
            Some(Reading::Failed(
                " The merge App isn't installed on devbox. ".into(),
            )),
            "queue/log/failed",
            "The merge App isn't installed on devbox.",
        ),
    ] {
        let rt = open(|s| {
            scenes::app_log(s);
            let key = (scenes::set_up().app, "acme/slice".to_owned());
            match reading {
                Some(r) => s.merge_apps.logs.insert(key, r),
                None => s.merge_apps.logs.remove(&key),
            };
        });
        assert_eq!(texts_in(&rt, key), vec![words.to_owned()]);
        assert!(!has(&rt, "queue/log/0"));
    }
}

#[test]
fn the_history_panel_shows_only_while_open_and_only_with_an_app() {
    let rt = open(|s| {
        scenes::app_running(s);
        s.merge_apps.logs.insert(
            (scenes::set_up().app, "acme/slice".into()),
            scenes::read(scenes::log()),
        );
    });
    assert!(!has(&rt, "queue/history"));
    let rt = open(|s| {
        scenes::app_log(s);
        s.merge_apps.list.clear();
    });
    assert!(!has(&rt, "queue/history"));
}

#[test]
fn closing_the_history_panel_hides_it() {
    let mut rt = open(scenes::app_log);
    assert!(has(&rt, "queue/history"));
    rt.click("queue/log/close");
    run(&mut rt, 0.3);
    assert!(!has(&rt, "queue/history"));
}

#[test]
fn the_history_panel_stays_open_across_filter_tabs() {
    let mut rt = open(scenes::app_log);
    rt.click("queue/filter/ready");
    run(&mut rt, 0.2);
    assert!(has(&rt, "queue/history"));
}

#[test]
fn an_inbox_refresh_without_an_app_for_the_owner_reads_nothing() {
    let mut rt = open(scenes::app_none);
    rt.update(|s, _| crate::merge_queue::refreshed(s));
    run(&mut rt, 0.1);
    assert!(rt.state.merge_apps.status.is_empty());
    assert!(rt.state.merge_apps.logs.is_empty());
}

#[test]
fn upgrade_shows_only_when_the_app_runs_another_version_and_pressing_it_starts_the_upgrade() {
    use super::merge_app_settings::{Upgrades, finish};
    let fake = Upgrades::install();
    let same = open(scenes::app_running);
    assert!(!has(&same, "queue/app/upgrade"), "same version: no Upgrade");
    let mut rt = open(scenes::app_upgrade);
    assert!(has(&rt, "queue/app/upgrade"));
    rt.click("queue/app/upgrade");
    run(&mut rt, 0.1);
    assert_eq!(rt.state.merge_apps.upgrading, Some(scenes::set_up().app));
    assert!(has(&rt, "queue/app/upgrading"));
    assert!(!has(&rt, "queue/app/upgrade"));
    finish(&mut rt, &fake);
    assert_eq!(fake.calls()[0], "upgrade devbox slice-merge-acme");
}

/// rc1: everything paused with branch updates on, this repository paused without them: the App doesn't update this
/// repository's branches (Pause::for_repo), so the banner mustn't say it does.
#[test]
fn rc1_banner_follows_the_pause_the_app_obeys() {
    let rt = open(|s| {
        scenes::app_paused(s);
        let app = scenes::set_up().app;
        let Some(Reading::Read { value: st, .. }) = s.merge_apps.status.get_mut(&app) else {
            unreachable!()
        };
        st.pause.all = Some(Pauser {
            by: "lee".into(),
            at: scenes::NOW,
            keep_updating_branches: true,
        });
        assert!(
            !st.pause
                .for_repo("acme/slice")
                .unwrap()
                .keep_updating_branches
        );
    });
    assert!(
        !shows(&rt, "still brings branches up to date"),
        "{:?}",
        texts_in(&rt, "queue/app/paused")
    );
}

/// p1: the App line reads well in a small window with History open: every part sits inside the queue, left of the
/// History panel, none overlaps another, and the status sentence isn't crushed to a word per line.
#[test]
fn the_app_line_s_parts_stay_inside_the_queue_at_both_window_sizes_with_history_open() {
    for size in [(1440.0, 900.0), (960.0, 600.0)] {
        let mut rt =
            rune::App::new(crate::spec()).headless_runtime(size, rune::Env::new(true, 1.0));
        rt.frame(0.0);
        rt.update(|s, _| scenes::app_upgrade_log(s));
        run(&mut rt, 0.3);
        let all = rt.elements();
        let el = |key: &str| {
            all.iter()
                .find(|e| !e.exiting && e.key.as_deref() == Some(key))
                .unwrap_or_else(|| panic!("{key} at {size:?}"))
        };
        let line = el("queue/app").rect;
        let history = el("queue/log").rect;
        assert!(
            line[0] + line[2] <= history[0] + 0.5,
            "the line ends left of History at {size:?}: {line:?} {history:?}"
        );
        let parts = [
            "status",
            "version",
            "upgrade",
            "keep-updating",
            "pause",
            "pause-all",
            "history",
        ]
        .map(|p| (p, el(&format!("queue/app/{p}")).rect));
        for (p, r) in parts {
            assert!(
                r[0] >= line[0] - 0.5 && r[0] + r[2] <= line[0] + line[2] + 0.5,
                "{p} at {size:?}: {r:?} outside {line:?}"
            );
        }
        for (i, (a, ra)) in parts.iter().enumerate() {
            for (b, rb) in &parts[i + 1..] {
                let apart = ra[0] + ra[2] <= rb[0] + 0.5
                    || rb[0] + rb[2] <= ra[0] + 0.5
                    || ra[1] + ra[3] <= rb[1] + 0.5
                    || rb[1] + rb[3] <= ra[1] + 0.5;
                assert!(apart, "{a} {ra:?} overlaps {b} {rb:?} at {size:?}");
            }
        }
        let status = el("queue/app/status");
        let one_line = status
            .text_style
            .as_ref()
            .map_or(24.0, |t| t.line_height * 1.5);
        assert!(
            status.rect[3] <= one_line,
            "the status sentence fits one line at {size:?}: {:?}",
            status.rect
        );
    }
}
