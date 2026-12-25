//! The connected repository's merge queue headless (AM-15, AM-20): every pull request whatever the inbox shows,
//! counts and filter tabs, every reason when expanded, the Merge button per entry, merge progress, and the page's
//! states (loading, no rules file, broken file, read error, nothing open). The queue is filled by hand with real
//! `rules::decide` verdicts (`auto_merge::live_scenes`); reading GitHub is the merge queue model's job.
use super::*;
use crate::merge_queue::{Entry, MergeButton, MergeState, Merging, Status};
use crate::views::pull_requests::auto_merge::live_scenes as scenes;

fn open(scene: fn(&mut State)) -> Runtime<State> {
    let mut rt = app();
    rt.set_viewport((960., 600.), 1.);
    rt.update(|s, _| scene(s));
    run(&mut rt, 0.3);
    rt
}

fn click(rt: &mut Runtime<State>, key: &str) {
    assert!(rt.find(key).is_some(), "{key} is on screen");
    rt.click(key);
    run(rt, 0.15);
}

fn entries(rt: &Runtime<State>) -> Vec<Entry> {
    rt.state.github.live.as_ref().unwrap().merge.entries.clone()
}

/// Keys present (live, mounted) in the tree, scrolled out of view or not.
fn has(rt: &Runtime<State>, key: &str) -> bool {
    rt.elements()
        .iter()
        .any(|e| !e.exiting && e.key.as_deref() == Some(key))
}

/// The top of the first text element showing `words`.
fn top(rt: &Runtime<State>, words: &str) -> Option<f32> {
    rt.elements()
        .iter()
        .find(|e| !e.exiting && e.text.as_deref().is_some_and(|t| t.contains(words)))
        .map(|e| e.rect[1])
}

/// The top of the first text element showing `words` inside the element keyed `key`.
fn top_in(rt: &Runtime<State>, key: &str, words: &str) -> Option<f32> {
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
        .find(|&i| {
            !all[i].exiting
                && all[i].text.as_deref().is_some_and(|t| t.contains(words))
                && inside(i)
        })
        .map(|i| all[i].rect[1])
}

fn shows(rt: &Runtime<State>, words: &str) -> bool {
    top(rt, words).is_some()
}

fn label(rt: &Runtime<State>, key: &str) -> Option<String> {
    rt.elements()
        .into_iter()
        .find(|e| !e.exiting && e.key.as_deref() == Some(key))
        .and_then(|e| e.label)
}

fn help(rt: &Runtime<State>, key: &str) -> Option<String> {
    rt.elements()
        .into_iter()
        .find(|e| !e.exiting && e.key.as_deref() == Some(key))
        .and_then(|e| e.help)
}

fn rows(rt: &Runtime<State>) -> Vec<u32> {
    let mut out: Vec<u32> = rt
        .elements()
        .iter()
        .filter(|e| !e.exiting)
        .filter_map(|e| e.key.as_deref()?.strip_prefix("queue/item/")?.parse().ok())
        .collect();
    out.dedup();
    out
}

#[test]
fn the_queue_lists_every_pull_request_whatever_the_inbox_filter_and_search() {
    let mut rt = open(scenes::mix);
    rt.update(|s, _| {
        let live = s.github.live.as_mut().unwrap();
        live.filter = PrFilter::Yours;
        s.github.search = rune::TextEdit::new("nothing matches this");
    });
    run(&mut rt, 0.2);
    let all: Vec<u32> = entries(&rt).iter().map(|e| e.number).collect();
    assert_eq!(all.len(), 7);
    assert_eq!(
        rows(&rt),
        all,
        "every entry, drafts included, in the queue's order"
    );
    assert!(
        shows(&rt, "Split the ledger client in two"),
        "titles come from the inbox list"
    );
}

#[test]
fn filter_tabs_count_each_group_and_show_only_it() {
    let mut rt = open(scenes::mix);
    let counts = rt.state.github.live.as_ref().unwrap().merge.counts();
    assert_eq!(
        (counts.ready, counts.waiting, counts.blocked, counts.no_rule),
        (3, 1, 2, 1)
    );
    for (key, want) in [
        ("all", "All · 7"),
        ("ready", "Ready · 3"),
        ("waiting", "Waiting · 1"),
        ("blocked", "Blocked · 2"),
        ("no-rule", "No rule · 1"),
    ] {
        assert_eq!(
            label(&rt, &format!("queue/filter/{key}")).as_deref(),
            Some(want)
        );
    }
    let of = |rt: &Runtime<State>, status: Status| -> Vec<u32> {
        entries(rt)
            .iter()
            .filter(|e| e.status() == status)
            .map(|e| e.number)
            .collect()
    };
    for (key, status) in [
        ("ready", Status::Ready),
        ("waiting", Status::Waiting),
        ("blocked", Status::Blocked),
        ("no-rule", Status::NoRule),
    ] {
        click(&mut rt, &format!("queue/filter/{key}"));
        assert_eq!(rows(&rt), of(&rt, status), "{key} shows only its group");
    }
    click(&mut rt, "queue/filter/all");
    assert_eq!(rows(&rt).len(), 7);

    let rt = open(scenes::broken);
    assert!(
        !has(&rt, "queue/filter/no-rule"),
        "No rule appears only when a pull request has none"
    );
    assert_eq!(
        label(&rt, "queue/filter/blocked").as_deref(),
        Some("Blocked · 7")
    );
}

#[test]
fn a_row_shows_its_first_reason_and_expanding_it_lists_every_reason_in_verdict_order() {
    let mut rt = open(scenes::mix);
    assert!(
        has(&rt, "queue/details/1486"),
        "the scene opens with the draft expanded"
    );
    click(&mut rt, "queue/filter/blocked");
    assert!(
        !has(&rt, "queue/details/1486"),
        "a filter tab collapses rows"
    );
    click(&mut rt, "queue/row/1471");
    let blocked = entries(&rt).into_iter().find(|e| e.number == 1471).unwrap();
    let mut reasons = blocked
        .decision
        .shared
        .as_ref()
        .unwrap()
        .verdict
        .reasons()
        .to_vec();
    // A line the verdict gives twice (a required check the rule also names) shows once, where it first comes.
    let mut seen = std::collections::HashSet::new();
    reasons.retain(|r| seen.insert(r.text.clone()));
    assert!(
        reasons.len() >= 3,
        "the scene's blocked PR has several reasons: {reasons:?}"
    );
    let tops: Vec<f32> = reasons
        .iter()
        .map(|r| {
            top_in(&rt, "queue/details/1471", &r.text)
                .unwrap_or_else(|| panic!("{} is shown", r.text))
        })
        .collect();
    assert!(
        tops.windows(2).all(|w| w[0] < w[1]),
        "Blocked before Waiting, as the verdict orders them: {reasons:#?} {tops:?}"
    );
    assert!(
        shows(&rt, "Reviewed changes  ·  Ask me"),
        "the winning rule and its mode"
    );
    assert!(
        shows(&rt, "Docs  ·  "),
        "the shared rule that doesn't apply, with why"
    );
    assert!(shows(&rt, "Your rule Read it myself: done"));

    // Collapsed, a row shows only its first reason and how many more.
    click(&mut rt, "queue/row/1471");
    assert!(!has(&rt, "queue/details/1471"));
    let row = "queue/item/1471";
    assert!(top_in(&rt, row, &reasons[0].text).is_some());
    assert!(top_in(&rt, row, &reasons[1].text).is_none());
    assert!(top_in(&rt, row, &format!("+{} more", reasons.len() - 1)).is_some());

    // The viewer's own unfinished step is labelled as theirs.
    let unread = entries(&rt).into_iter().find(|e| e.number == 1488).unwrap();
    let step = &unread.decision.steps[0];
    let mine = &step.verdict.reasons()[0].text;
    click(&mut rt, "queue/filter/ready");
    click(&mut rt, "queue/row/1488");
    assert!(has(&rt, "queue/details/1488"));
    assert!(shows(&rt, &format!("Your rule Read it myself: {mine}")));
}

#[test]
fn automatic_ready_rows_say_the_merge_app_merges_them() {
    let rt = open(scenes::mix);
    assert!(shows(
        &rt,
        "The merge App merges it  ·  Docs  ·  Merges automatically"
    ));
    assert!(
        !has(&rt, "queue/merge/1490"),
        "no Merge button for an automatic rule"
    );
}

#[test]
fn each_merge_button_follows_its_entry() {
    let rt = open(scenes::mix);
    for e in entries(&rt) {
        let key = format!("queue/merge/{}", e.number);
        match e.button() {
            MergeButton::Hidden => assert!(!has(&rt, &key), "{key} is hidden"),
            MergeButton::Ready => {
                assert!(has(&rt, &key));
                assert_eq!(help(&rt, &key), Some(format!("Merge #{} now", e.number)));
            }
            MergeButton::Disabled(why) => {
                assert!(has(&rt, &key));
                assert_eq!(
                    help(&rt, &key),
                    Some(why),
                    "a disabled Merge carries its reason"
                );
            }
        }
    }
}

#[test]
fn clicking_an_enabled_merge_button_starts_that_merge_and_a_disabled_one_does_nothing() {
    let mut rt = open(scenes::mix);
    rt.update(|s, _| s.github.live.as_mut().unwrap().merge.merging = None);
    run(&mut rt, 0.1);
    let ready: Vec<Entry> = entries(&rt)
        .into_iter()
        .filter(|e| e.status() == Status::Ready)
        .collect();
    let enabled = ready
        .iter()
        .find(|e| e.button() == MergeButton::Ready)
        .expect("a Ready row with an enabled Merge button")
        .number;
    click(&mut rt, "queue/filter/ready");
    for e in &ready {
        if let MergeButton::Disabled(_) = e.button() {
            click(&mut rt, &format!("queue/merge/{}", e.number));
            assert_eq!(rt.state.github.live.as_ref().unwrap().merge.merging, None);
        }
    }
    click(&mut rt, &format!("queue/merge/{enabled}"));
    let merging = rt.state.github.live.as_ref().unwrap().merge.merging.clone();
    assert_eq!(
        merging.map(|m| m.number),
        Some(enabled),
        "the click reached merge_queue::merge"
    );
}

#[test]
fn while_one_merge_runs_every_other_merge_button_waits() {
    let mut rt = open(scenes::mix);
    let enabled = entries(&rt)
        .into_iter()
        .find(|e| e.button() == MergeButton::Ready)
        .expect("an enabled Merge button")
        .number;
    let other = entries(&rt)
        .into_iter()
        .map(|e| e.number)
        .find(|&n| n != enabled)
        .expect("another pull request");
    click(&mut rt, "queue/filter/ready");
    for state in [MergeState::Checking, MergeState::Merging] {
        let running = Merging {
            number: other,
            state,
        };
        let set = running.clone();
        rt.update(move |s, _| s.github.live.as_mut().unwrap().merge.merging = Some(set));
        run(&mut rt, 0.1);
        let key = format!("queue/merge/{enabled}");
        assert_eq!(
            help(&rt, &key).as_deref(),
            Some("Another merge is running. Wait for it to finish."),
            "{:?}",
            running.state
        );
        rt.click(&key);
        run(&mut rt, 0.1);
        assert_eq!(
            rt.state.github.live.as_ref().unwrap().merge.merging,
            Some(running),
            "the click does nothing"
        );
    }
    for state in [
        MergeState::Merged,
        MergeState::Failed("Head branch was modified.".into()),
    ] {
        rt.update(move |s, _| {
            s.github.live.as_mut().unwrap().merge.merging = Some(Merging {
                number: other,
                state,
            })
        });
        run(&mut rt, 0.1);
        assert_eq!(
            help(&rt, &format!("queue/merge/{enabled}")),
            Some(format!("Merge #{enabled} now")),
            "a finished merge frees the others"
        );
    }
}

#[test]
fn merge_progress_and_failure_show_on_the_row() {
    let mut rt = open(scenes::mix);
    assert!(has(&rt, "queue/failed/1482"));
    assert!(shows(
        &rt,
        "Not merged: Head branch was modified. Review and try the merge again."
    ));
    for (state, key, words) in [
        (MergeState::Checking, "queue/merging/1482", "Checking…"),
        (MergeState::Merging, "queue/merging/1482", "Merging…"),
        (MergeState::Merged, "queue/merged/1482", "Merged"),
    ] {
        rt.update(|s, _| {
            s.github.live.as_mut().unwrap().merge.merging = Some(Merging {
                number: 1482,
                state: state.clone(),
            })
        });
        run(&mut rt, 0.1);
        assert!(has(&rt, key), "{words}");
        assert!(shows(&rt, words));
        assert!(
            !has(&rt, "queue/merge/1482"),
            "no Merge button while {words}"
        );
        assert!(!has(&rt, "queue/failed/1482"));
    }
}

#[test]
fn a_broken_rules_file_shows_its_line_above_every_pull_request_blocked() {
    let mut rt = open(scenes::broken);
    assert!(has(&rt, "queue/broken"));
    assert!(shows(&rt, "line 6: "), "the callout names the line");
    assert!(has(&rt, "queue/rules-file"), "a link to the file on GitHub");
    assert_eq!(rows(&rt).len(), 7, "the pull requests are still listed");
    assert!(entries(&rt).iter().all(|e| e.status() == Status::Blocked));
    assert!(shows(&rt, "Blocked until the rules file is fixed"));
    click(&mut rt, "queue/row/1490");
    assert!(
        top_in(
            &rt,
            "queue/details/1490",
            "The rules file can't be read: line 6"
        )
        .is_some()
    );
}

#[test]
fn without_a_rules_file_the_page_says_so_and_its_button_opens_automations() {
    let mut rt = open(scenes::no_rules);
    assert!(has(&rt, "queue/no-rules"));
    assert!(shows(&rt, "No merge rules yet"));
    assert!(rows(&rt).is_empty());
    assert!(
        !has(&rt, "queue/rules"),
        "one Merge rules button, in the empty state"
    );
    click(&mut rt, "queue/no-rules/rules");
    assert_eq!(rt.state.route, Route::Automations);
}

#[test]
fn merge_rules_in_the_header_opens_automations() {
    let mut rt = open(scenes::mix);
    click(&mut rt, "queue/rules");
    assert_eq!(rt.state.route, Route::Automations);
}

#[test]
fn loading_read_errors_and_an_empty_repository_each_have_a_state() {
    let mut rt = open(scenes::mix);
    let set = |rt: &mut Runtime<State>, edit: fn(&mut crate::merge_queue::MergeQueue)| {
        rt.update(|s, _| edit(&mut s.github.live.as_mut().unwrap().merge));
        run(rt, 0.2);
    };
    // A failed refresh keeps the last entries under the error.
    set(&mut rt, |q| {
        q.error = Some("gh: Bad credentials (HTTP 401)".into())
    });
    assert!(has(&rt, "queue/error"));
    assert!(shows(&rt, "Bad credentials"));
    assert_eq!(rows(&rt).len(), 7);
    // A refresh over a good read says so without hiding anything.
    set(&mut rt, |q| {
        q.error = None;
        q.loading = true;
    });
    assert!(has(&rt, "queue/updating"));
    assert_eq!(rows(&rt).len(), 7);
    // The first read.
    set(&mut rt, |q| {
        *q = crate::merge_queue::MergeQueue {
            loading: true,
            ..Default::default()
        }
    });
    assert!(has(&rt, "queue/loading"));
    assert!(rows(&rt).is_empty());
    // The first read failed.
    set(&mut rt, |q| {
        *q = crate::merge_queue::MergeQueue {
            error: Some("gh: timeout".into()),
            ..Default::default()
        }
    });
    assert!(has(&rt, "queue/error"));
    assert!(!has(&rt, "queue/loading"));
    // Rules, but nothing open.
    set(&mut rt, |q| {
        *q = scenes::queue(scenes::file(Some(scenes::RULES)));
        q.entries.clear();
    });
    assert!(has(&rt, "queue/empty"));
    assert!(shows(&rt, "No open pull requests"));
}

#[test]
fn a_filter_with_nothing_in_it_says_so() {
    let mut rt = open(scenes::mix);
    rt.update(|s, _| {
        let q = &mut s.github.live.as_mut().unwrap().merge;
        q.entries.retain(|e| e.status() != Status::Waiting);
    });
    run(&mut rt, 0.1);
    click(&mut rt, "queue/filter/waiting");
    assert!(has(&rt, "queue/empty"));
    assert!(rows(&rt).is_empty());
}

#[test]
fn the_collaboration_row_shows_auto_merge_when_connected() {
    let mut rt = app();
    rt.set_viewport((960., 600.), 1.);
    rt.update(|s, _| {
        scenes::connected(s, scenes::queue(scenes::file(Some(scenes::RULES))));
        s.route = Route::PullRequests(PrFilter::All);
    });
    run(&mut rt, 0.3);
    assert!(has(&rt, "sidebar/automations"));
    click(&mut rt, "sidebar/auto-merge");
    assert_eq!(rt.state.route, Route::AutoMerge);
    assert!(has(&rt, "queue/list"), "the live queue, not the demo's");
    assert_eq!(rows(&rt).len(), 7);
    // Automations sits next to it, and the inbox is one click back.
    click(&mut rt, "sidebar/automations");
    assert_eq!(rt.state.route, Route::Automations);
    click(&mut rt, "sidebar/auto-merge");
    click(&mut rt, "sidebar/prs");
    assert_eq!(rt.state.route, Route::PullRequests(PrFilter::All));
}

#[test]
fn a_second_failing_jev_statement_is_marked_failed_too() {
    let rt = open(scenes::jev_both_fail);
    let all = rt.elements();
    let mark = |statement: &str| {
        let i = all
            .iter()
            .position(|e| {
                !e.exiting
                    && e.text
                        .as_deref()
                        .is_some_and(|t| t.starts_with(&format!("“{statement}”:")))
            })
            .unwrap_or_else(|| panic!("no line for {statement}"));
        let icon = &all[i - 1];
        assert_eq!(icon.parent, all[i].parent, "the icon is the line's sibling");
        (icon.text_color, icon.fill)
    };
    let first = mark("keeps card numbers out of logs");
    let second = mark("retries a failed refund at most once");
    assert_eq!(first, second, "both failing statements use the danger icon");
}

#[test]
fn a_broken_review_settings_file_isnt_blamed_on_the_rules_file() {
    use slice_core::rules::{self, SettingsFile};
    let mut rt = open(scenes::mix);
    let error = rules::parse_settings("version: 1\nsensitve: []\n").expect_err("a typo is refused");
    rt.update(move |s, _| {
        let q = &mut s.github.live.as_mut().unwrap().merge;
        let settings = SettingsFile::Broken(error).or_device(Vec::new());
        let file = q.file.clone().unwrap();
        assert!(matches!(file, rules::RulesFile::Rules(_)));
        for e in &mut q.entries {
            e.decision = rules::decide(&file, &settings, &[], &e.snap);
        }
        q.settings = Some(settings);
    });
    run(&mut rt, 0.3);
    assert!(entries(&rt).iter().all(|e| e.status() == Status::Blocked));
    assert!(!shows(&rt, "Blocked until the rules file is fixed"));
    assert!(shows(&rt, "Blocked until the review settings file is fixed"));
    assert!(rt.find("queue/settings-broken").is_some());
}
