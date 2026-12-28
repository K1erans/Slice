//! Headless interaction tests: drive the real app (view, `on_key`, `poll`) with
//! clicks, typing and shortcuts on Rune's virtual clock, and check the mock state.

use rune::{App, Env, Key, KeyEvent, Mods, Runtime};

use crate::state::{PrFilter, Route, State};

fn app() -> Runtime<State> {
    let mut rt = App::new(crate::spec()).headless_runtime((1440.0, 900.0), Env::new(true, 1.0));
    rt.frame(0.0);
    rt
}

/// Advance the virtual clock by `secs` in 60 Hz frames.
fn run(rt: &mut Runtime<State>, secs: f64) {
    for _ in 0..(secs * 60.0).ceil() as usize {
        rt.frame(1.0 / 60.0);
    }
}

fn type_text(rt: &mut Runtime<State>, s: &str) {
    rt.key(KeyEvent {
        key: Key::Text(s.into()),
        mods: Mods::default(),
    });
    run(rt, 0.1);
}

/// The platform's primary shortcut (Command on macOS, Ctrl elsewhere).
fn ctrl(rt: &mut Runtime<State>, c: char, shift: bool) {
    let mods = Mods {
        cmd: true,
        ctrl: !cfg!(target_os = "macos"),
        shift,
        ..Mods::default()
    };
    rt.key(KeyEvent {
        key: Key::Command(c),
        mods,
    });
    run(rt, 0.1);
}

#[test]
fn commit_moves_included_files_into_history() {
    let mut rt = app();
    let (commits, changes, ahead) = (rt.state.commits.len(), rt.state.changes.len(), rt.state.branch().ahead);
    let included = rt.state.included_count();
    assert!(included > 0);

    rt.click("changes/summary");
    run(&mut rt, 0.1);
    type_text(&mut rt, "Make ledger timeouts configurable");
    rt.click("changes/commit");
    run(&mut rt, 0.2);

    let s = &rt.state;
    assert_eq!(s.commits.len(), commits + 1, "a commit was added");
    assert_eq!(s.commits[0].summary, "Make ledger timeouts configurable");
    assert!(s.commits[0].unpushed);
    assert_eq!(s.changes.len(), changes - included, "included files left Changes");
    assert_eq!(s.branch().ahead, ahead + 1);
    assert!(!s.toasts.is_empty(), "a toast confirms it");
}

#[test]
fn commit_button_does_nothing_without_a_summary() {
    let mut rt = app();
    let commits = rt.state.commits.len();
    rt.click("changes/commit");
    run(&mut rt, 0.2);
    assert_eq!(rt.state.commits.len(), commits);
}

#[test]
fn push_runs_then_clears_the_ahead_count() {
    let mut rt = app();
    rt.state.route = Route::History;
    run(&mut rt, 0.1);
    assert!(rt.state.unpushed_count() > 0);

    rt.click("toolbar/sync");
    run(&mut rt, 0.2);
    assert!(rt.state.op.is_some(), "push is in flight");
    run(&mut rt, 2.0);

    let s = &rt.state;
    assert!(s.op.is_none(), "push finished");
    assert_eq!(s.branch().ahead, 0);
    assert_eq!(s.unpushed_count(), 0);
}

#[test]
fn toasts_expire() {
    let mut rt = app();
    rt.click("toolbar/sync");
    run(&mut rt, 2.0);
    assert!(!rt.state.toasts.is_empty());
    run(&mut rt, 4.0);
    assert!(rt.state.toasts.is_empty(), "toasts clear after ~3s");
}

#[test]
fn discard_confirmation_removes_the_file() {
    let mut rt = app();
    crate::views::changes::scene_discard_dialog(&mut rt.state);
    run(&mut rt, 0.3);
    let changes = rt.state.changes.len();
    rt.click("changes/discard/confirm");
    run(&mut rt, 0.3);
    assert_eq!(rt.state.changes.len(), changes - 1);
}

#[test]
fn submitting_an_approval_clears_the_review_request() {
    let mut rt = app();
    rt.state.navigate(Route::PullRequests(PrFilter::WaitingOnYou));
    run(&mut rt, 0.2);
    let pr = |s: &State| s.pull_requests.iter().find(|p| p.number == 1482).unwrap().clone();
    assert!(pr(&rt.state).review_requested);
    let comments = pr(&rt.state).comments.len();

    rt.click("prs/submit-review");
    run(&mut rt, 0.3);

    let after = pr(&rt.state);
    assert!(!after.review_requested, "review submitted");
    assert_eq!(after.comments.len(), comments + 1, "a review comment was added");
}

#[test]
fn shortcuts_navigate_and_toggle() {
    let mut rt = app();
    ctrl(&mut rt, '2', false);
    assert_eq!(rt.state.route, Route::History);
    ctrl(&mut rt, '4', false);
    assert_eq!(rt.state.route, Route::PullRequests(PrFilter::Yours));
    ctrl(&mut rt, '1', false);
    assert_eq!(rt.state.route, Route::Changes);
    ctrl(&mut rt, '\\', false);
    assert!(!rt.state.sidebar_visible);
}

#[test]
fn browsing_and_filtering_branches_does_not_check_them_out() {
    let mut rt = app();
    rt.click("sidebar/branches");
    run(&mut rt, 0.1);
    assert_eq!(rt.state.route, Route::Branch(0));
    rt.click("branch/search");
    type_text(&mut rt, "PRIYA");
    assert!(rt.find("branch/row/0").is_none());
    rt.click("branch/row/2");
    run(&mut rt, 0.1);
    assert_eq!(rt.state.route, Route::Branch(2));
    assert_eq!(rt.state.current_branch, 0);
    rt.click("branch/action/primary");
    run(&mut rt, 0.1);
    assert_eq!(rt.state.current_branch, 2);
}

#[test]
fn new_branch_shortcut_focuses_the_name_and_enter_switches() {
    let mut rt = app();
    ctrl(&mut rt, 'n', true);
    type_text(&mut rt, "kk/next feature");
    rt.key(KeyEvent {
        key: Key::Enter,
        mods: Mods::default(),
    });
    run(&mut rt, 0.1);
    assert_eq!(rt.state.branch().name, "kk/next-feature");
    assert_eq!(rt.state.route, Route::Branch(rt.state.current_branch));
    assert!(rt.find("branch/new-name").is_none());
}

#[test]
fn layouts_keep_routes_and_commit_drafts_at_minimum_size() {
    let mut rt = app();
    rt.click("changes/summary");
    type_text(&mut rt, "Keep my draft");
    rt.set_viewport((960.0, 600.0), 1.0);
    for layout in crate::state::Layout::ALL {
        rt.click("sidebar/appearance");
        run(&mut rt, 0.1);
        rt.click(&format!("settings/appearance/layout/{}", layout.id()));
        run(&mut rt, 0.1);
        assert_eq!(rt.state.settings.layout, layout);
        rt.click("settings/done");
        run(&mut rt, 0.1);
        assert_eq!(rt.state.route, Route::Changes);
        assert!(rt.find("changes/commit").is_some());
        rt.click("sidebar/prs");
        run(&mut rt, 0.1);
        assert_eq!(rt.state.route, Route::PullRequests(PrFilter::All));
        rt.click("sidebar/changes");
        run(&mut rt, 0.1);
        assert_eq!(rt.state.changes_ui.summary.text, "Keep my draft");
    }
}

#[test]
fn api_bot_opens_in_every_layout_at_minimum_size() {
    let mut rt = app();
    rt.set_viewport((960.0, 600.0), 1.0);
    for layout in crate::state::Layout::ALL {
        rt.update(|s, _| s.settings.layout = layout);
        run(&mut rt, 0.1);
        if layout == crate::state::Layout::Sidebar {
            assert!(rt.find("sidebar/api-bot").is_none());
            rt.click("sidebar/more");
            run(&mut rt, 0.1);
        }
        rt.click("sidebar/api-bot");
        run(&mut rt, 0.1);
        assert_eq!(rt.state.route, Route::ApiBot);
        assert!(rt.find("api-bot/list-pane").is_some());
        assert!(rt.find("api-bot/detail").is_some());
        rt.click("sidebar/changes");
        assert_eq!(rt.state.route, Route::Changes);
    }
}

#[test]
fn api_bot_tabs_and_settings_render_and_fit_at_minimum_size() {
    let mut rt = app();
    rt.set_viewport((960.0, 600.0), 1.0);
    let scenes: [(&str, fn(&mut crate::state::State)); 8] = [
        ("api-bot", crate::views::api_bot::scene),
        ("api-bot-apis", crate::views::api_bot::scene_apis),
        ("api-bot-org", crate::views::api_bot::scene_org),
        ("api-bot-prose", crate::views::api_bot::scene_prose),
        ("api-bot-empty", crate::views::api_bot::scene_empty),
        ("api-bot-editor", crate::views::api_bot::scene_editor),
        (
            "settings-server-apps-multi",
            crate::views::settings::server_apps::scene_multi_app,
        ),
        (
            "settings-server-apps-api-bot",
            crate::views::settings::server_apps::scene_api_bot,
        ),
    ];
    for (name, scene) in scenes {
        for layout in crate::state::Layout::ALL {
            rt.update(|s, _| {
                s.settings.layout = layout;
                scene(s);
            });
            run(&mut rt, 0.1);
            for el in rt.elements() {
                let right = el.rect[0] + el.rect[2];
                assert!(
                    right <= 961.0,
                    "scene `{name}` in layout `{}` overflowed right edge: {:?} right={right}",
                    layout.id(),
                    el.key,
                );
            }
        }
    }
}

#[test]
fn labelled_tabs_leave_room_for_controls_during_a_merge() {
    let mut rt = app();
    rt.update(|s, _| {
        s.settings.layout = crate::state::Layout::Tabs;
        s.merge = Some(crate::mock::merge_conflicts());
    });
    run(&mut rt, 0.1);
    rt.click("sidebar/api-bot");
    assert_eq!(rt.state.route, Route::ApiBot);
    rt.click("sidebar/hide");
    assert!(!rt.state.sidebar_visible);
}

#[test]
fn changing_density_preserves_selected_and_included_files() {
    let mut rt = app();
    rt.click("changes/file/1");
    rt.click("changes/file/2/include");
    run(&mut rt, 0.1);
    let n = rt.state.included_count();
    assert!(!rt.state.changes[2].included);
    rt.click("changes/density");
    run(&mut rt, 0.1);
    assert!(rt.state.settings.compact_files);
    assert_eq!(rt.state.included_count(), n);
    assert_eq!(rt.state.changes_ui.selected.as_ref(), Some(&rt.state.changes[1].path));
}

#[test]
fn guided_review_offers_sources_and_resumes_the_chosen_review() {
    use crate::guide::ReviewTarget;
    let mut rt = app();
    rt.click("sidebar/prs");
    run(&mut rt, 0.1);
    rt.click("prs/local-review");
    run(&mut rt, 0.1);
    assert!(rt.find("review/link").is_some());
    assert!(rt.find("review/start-local").is_some());
    rt.click("review/start-branch");
    run(&mut rt, 0.1);
    assert_eq!(rt.state.review.as_ref().unwrap().target, ReviewTarget::Branch);
    rt.click("sidebar/changes");
    rt.click("sidebar/prs");
    run(&mut rt, 0.1);
    rt.click("prs/local-review");
    run(&mut rt, 0.1);
    assert_eq!(rt.state.route, Route::Review);
    assert_eq!(rt.state.review.as_ref().unwrap().target, ReviewTarget::Branch);
}

#[test]
fn branch_briefing_has_one_sync_action_and_recent_commits_open_history() {
    let mut rt = app();
    rt.state.changes.clear();
    ctrl(&mut rt, 'b', false);
    assert_eq!(rt.state.route, Route::Branch(0));
    assert!(rt.find("toolbar/sync").is_none());
    assert!(rt.find("branch/action/primary").is_some());
    rt.click("branch/commit/1");
    run(&mut rt, 0.1);
    assert_eq!(rt.state.route, Route::History);
    assert_eq!(rt.state.history_ui.selected.as_ref(), Some(&rt.state.commits[1].sha));
}

#[test]
fn pr_management_requires_confirmation_and_keeps_the_branch() {
    use crate::state::PrState;
    for (button, state) in [("prs/close", PrState::Closed), ("prs/merge", PrState::Merged)] {
        let mut rt = app();
        rt.state.open_pull_request(1482);
        let branches = rt.state.branches.len();
        run(&mut rt, 0.2);
        rt.click(button);
        run(&mut rt, 0.2);
        rt.click("prs/confirm/cancel");
        run(&mut rt, 0.2);
        assert_eq!(rt.state.pull_requests[0].state, PrState::Open);
        rt.click(button);
        run(&mut rt, 0.2);
        rt.click("prs/confirm/confirm");
        run(&mut rt, 0.2);
        assert_eq!(rt.state.pull_requests[0].state, state);
        assert!(!rt.state.pull_requests[0].review_requested);
        assert_eq!(rt.state.branches.len(), branches);
        assert!(rt.find("prs/merge").is_none());
    }
}

#[test]
fn pr_branch_actions_work_from_inbox() {
    let mut rt = app();
    rt.state.open_pull_request(1482);
    run(&mut rt, 0.2);
    rt.click("prs/push");
    run(&mut rt, 0.2);
    assert!(rt.state.op.is_none());
    rt.click("prs/confirm/confirm");
    run(&mut rt, 2.0);
    assert_eq!(rt.state.branch().ahead, 0);
    let count = rt.state.pull_requests.len();
    rt.click("prs/create");
    run(&mut rt, 0.2);
    rt.click("branch/pr/confirm");
    run(&mut rt, 0.2);
    assert_eq!(rt.state.pull_requests.len(), count + 1);
    assert_eq!(rt.state.route, Route::PullRequests(PrFilter::Yours));
}

#[cfg(unix)]
mod github_inbox;

#[test]
fn conversation_files_and_guide_share_one_pr() {
    let mut rt = app();
    rt.click("sidebar/prs");
    run(&mut rt, 0.2);
    assert!(rt.find("sidebar/review").is_none());
    rt.click("prs/row/1479");
    run(&mut rt, 0.2);
    rt.update(|s, _| s.prs_ui.comment.replace_text("Still drafting"));
    rt.click("prs/guided-review");
    run(&mut rt, 0.2);
    assert_eq!(
        rt.state.review.as_ref().unwrap().target,
        crate::guide::ReviewTarget::PullRequest(1479)
    );
    rt.click("prs/files");
    run(&mut rt, 0.2);
    assert_eq!(rt.state.selected_pr, Some(1479));
    assert_eq!(rt.state.prs_ui.tab, crate::views::pull_requests::PrTab::Files);
    ctrl(&mut rt, 'r', false);
    assert_eq!(rt.state.route, Route::Review);
    rt.click("prs/conversation");
    run(&mut rt, 0.2);
    assert_eq!(rt.state.selected_pr, Some(1479));
    assert_eq!(rt.state.prs_ui.comment.text, "Still drafting");
    assert_eq!(rt.state.route, Route::PullRequests(PrFilter::All));
}

#[test]
fn pr_files_can_be_searched_focused_and_hidden() {
    let mut rt = app();
    rt.update(|s, _| crate::views::pull_requests::scene_files(s));
    run(&mut rt, 0.2);
    rt.click("prs/path/1");
    run(&mut rt, 0.2);
    assert!(rt.find("prs/1482/file/1/card").is_some());
    assert!(rt.find("prs/1482/file/0/card").is_none());
    rt.click("prs/show-all");
    run(&mut rt, 0.2);
    rt.click("prs/viewed/0");
    run(&mut rt, 0.2);
    rt.click("prs/hide-viewed");
    run(&mut rt, 0.2);
    assert!(rt.find("prs/path/0").is_none());
    assert!(rt.find("prs/path/1").is_some());
    rt.click("prs/file-search");
    type_text(&mut rt, "no_such_file");
    assert!(rt.find("prs/path/1").is_none());
    rt.click("prs/show-all");
    run(&mut rt, 0.2);
    assert!(rt.find("prs/path/0").is_some());
    rt.click("prs/back");
    run(&mut rt, 0.1);
    assert!(rt.find("prs/list").is_some());
}

#[test]
fn queued_comments_can_be_previewed_cancelled_and_removed() {
    let mut rt = app();
    rt.set_viewport((960.0, 600.0), 1.0);
    rt.update(|s, _| crate::views::pull_requests::scene_pending(s));
    run(&mut rt, 0.2);
    let before = rt.state.pull_requests[0].comments.len();
    rt.click("prs/pending/cancel");
    run(&mut rt, 0.2);
    assert_eq!(rt.state.pull_requests[0].comments.len(), before);
    rt.click("prs/finish");
    run(&mut rt, 0.2);
    rt.click("prs/remove/0");
    run(&mut rt, 0.2);
    assert!(rt.find("prs/remove/0").is_none());
    rt.click("prs/pending/confirm");
    run(&mut rt, 0.2);
    assert_eq!(rt.state.pull_requests[0].comments.len(), before + 1);
}

#[test]
fn collaboration_tabs_filter_and_reopen_pending_reviews_in_all_layouts() {
    let mut rt = app();
    rt.set_viewport((960.0, 600.0), 1.0);
    rt.update(|s, _| crate::views::pull_requests::scene_progress(s));
    for layout in crate::state::Layout::ALL {
        rt.update(|s, _| s.settings.layout = layout);
        run(&mut rt, 0.1);
        let grouped = layout == crate::state::Layout::Sidebar;
        if grouped {
            rt.click("sidebar/prs");
            run(&mut rt, 0.1);
        }
        for (key, tab, filter) in [
            ("review-requests", "requests", PrFilter::WaitingOnYou),
            ("my-prs", "mine", PrFilter::Yours),
            ("prs", "all", PrFilter::All),
            ("pending-reviews", "pending", PrFilter::Pending),
        ] {
            let target = if grouped { format!("prs/filter/{tab}") } else { format!("sidebar/{key}") };
            rt.click(&target);
            run(&mut rt, 0.1);
            assert_eq!(rt.state.route, Route::PullRequests(filter));
            assert_eq!(rt.find("prs/row/1482").is_some(), filter != PrFilter::Yours);
            if filter == PrFilter::All {
                rt.click("prs/search");
                type_text(&mut rt, "#1479");
                assert!(rt.find("prs/row/1479").is_some());
                assert!(rt.find("prs/row/1482").is_none());
            }
        }
        assert!(rt.find("prs/row/1479").is_none());
        rt.click("prs/view-note/0");
        run(&mut rt, 0.1);
        assert!(rt.find("prs/1482/file/1/card").is_some());
        assert!(rt.find("prs/1482/file/0/card").is_none());
        rt.click("prs/back");
        run(&mut rt, 0.1);
        rt.click("prs/finish");
        run(&mut rt, 0.1);
        assert!(rt.find("prs/remove/0").is_some());
        rt.click("prs/pending/cancel");
        run(&mut rt, 0.1);
    }
}

#[test]
fn hidden_sidebar_keeps_collaboration_tabs_and_updates_the_pending_list() {
    let mut rt = app();
    rt.set_viewport((960.0, 600.0), 1.0);
    rt.update(|s, _| {
        crate::views::pull_requests::scene_progress(s);
        s.sidebar_visible = false;
    });
    run(&mut rt, 0.1);
    assert!(rt.find("prs/collaboration").is_some());
    rt.click("sidebar/pending-reviews");
    run(&mut rt, 0.1);
    assert!(rt.find("prs/unsent").is_some());
    for key in ["prs/finish", "prs/remove/0", "prs/pending/cancel", "sidebar/pending-reviews"] {
        rt.click(key);
        run(&mut rt, 0.1);
    }
    assert_eq!(rt.state.route, Route::PullRequests(PrFilter::Pending));
    assert!(rt.find("prs/list-empty").is_some());
    assert!(rt.find("prs/unsent").is_none());
    assert!(rt.find("prs/finish").is_none());
}

mod review_tools;
mod connectors;

mod guided_button;
mod auto_merge;
mod auto_merge_live;
mod merge_app_settings;
mod merge_app_queue;
mod automations_merge;
mod review_settings_ui;
mod automations_share;
mod scenes;
mod changes_diff;
mod pr_diff;
pub(crate) mod guide_engine;
mod guide_frame;
mod guide_lines;
mod ai_tools;
mod ai_rereview;
pub(crate) mod ai_ui;
mod history_ui;
mod history_list;
mod perf_bench;
mod automations_conditions;
pub(crate) mod autowiki_first;
pub(crate) mod autowiki_update;

#[test]
fn history_rows_open_a_diff_focused_commit_that_steps_and_returns() {
    let key = |rt: &mut Runtime<State>, key: Key| {
        rt.key(KeyEvent { key, mods: Mods::default() });
        run(rt, 0.1);
    };
    let mut rt = app();
    rt.state.route = Route::History;
    run(&mut rt, 0.1);
    let history = rt.state.history();
    let (first, second) = (rt.state.commits[history[0]].sha.clone(), rt.state.commits[history[1]].sha.clone());
    assert!(rt.find("history/back").is_none(), "History starts on the list");

    rt.click(&format!("history/commit/{second}"));
    run(&mut rt, 0.1);
    assert_eq!(rt.state.history_ui.open.as_ref(), Some(&second));
    assert!(rt.find("history/back").is_some());
    assert!(rt.find(&format!("history/commit/{first}")).is_none(), "the commit screen replaces the list");

    key(&mut rt, Key::Text("k".into()));
    assert_eq!(rt.state.history_ui.open.as_ref(), Some(&first), "K shows the newer commit");
    key(&mut rt, Key::Text("k".into()));
    assert_eq!(rt.state.history_ui.open.as_ref(), Some(&first), "nothing is newer than the tip");
    key(&mut rt, Key::Text("j".into()));
    assert_eq!(rt.state.history_ui.open.as_ref(), Some(&second), "J shows the older commit");

    key(&mut rt, Key::Escape);
    assert_eq!(rt.state.history_ui.open, None);
    assert_eq!(rt.state.history_ui.selected.as_ref(), Some(&second), "the card just shown stays highlighted");
    assert!(rt.find(&format!("history/commit/{first}")).is_some());

    // An open commit hides navigation so the diff gets the window; Ctrl+\ brings it back,
    // and the sidebar's History entry then goes back to the list.
    assert!(rt.find("sidebar/history").is_some());
    rt.click(&format!("history/commit/{first}"));
    run(&mut rt, 0.1);
    assert!(rt.find("sidebar/history").is_none(), "navigation hides over an open commit");
    assert!(rt.find("history/title").is_some(), "the toolbar carries the commit's title");
    ctrl(&mut rt, '\\', false);
    assert!(rt.find("sidebar/history").is_some());
    assert!(rt.state.sidebar_visible, "the global setting is untouched");
    rt.click("sidebar/history");
    run(&mut rt, 0.1);
    assert_eq!(rt.state.history_ui.open, None);
    assert!(rt.find("sidebar/history").is_some(), "the list keeps navigation");

    rt.click("history/unpushed-only");
    run(&mut rt, 0.1);
    let unpushed = rt.state.unpushed_count();
    assert!(unpushed > 0 && unpushed < history.len());
    assert!(rt.find(&format!("history/commit/{first}")).is_some(), "the unpushed tip stays");
    assert!(history.iter().filter(|&&i| !rt.state.is_unpushed(&rt.state.commits[i])).all(|&i| rt.find(&format!("history/commit/{}", rt.state.commits[i].sha)).is_none()));
}

#[test]
fn history_search_matches_file_paths() {
    let mut rt = app();
    rt.state.route = Route::History;
    rt.state.history_ui.search = rune::TextEdit::new("metrics.ts");
    run(&mut rt, 0.1);
    let shown: Vec<_> = rt.state.history().into_iter().filter(|&i| rt.find(&format!("history/commit/{}", rt.state.commits[i].sha)).is_some()).collect();
    assert!(!shown.is_empty());
    for i in shown {
        let c = &rt.state.commits[i];
        assert!(!c.summary.to_lowercase().contains("metrics.ts"));
        assert!(c.file_stats().unwrap().iter().any(|f| f.path.contains("metrics.ts")));
    }
}

#[test]
fn profiler_toggles_and_traces_history_commits() {
    struct Restore;
    impl Drop for Restore {
        fn drop(&mut self) {
            crate::profiler::set_recording(false);
            crate::profiler::clear();
        }
    }
    let _restore = Restore;

    let mut rt = App::new(crate::spec()).headless_runtime((960.0, 600.0), Env::new(true, 1.0));
    rt.frame(0.0);
    assert!(!rt.state.profiler_ui.open);

    // Toggle profiler on with Ctrl+Shift+I.
    ctrl(&mut rt, 'i', true);
    assert!(rt.state.profiler_ui.open, "Ctrl+Shift+I opens the profiler drawer");
    assert!(rt.find("profiler/drawer").is_some());

    // Navigate to History and open the tip commit while profiler is recording.
    ctrl(&mut rt, '2', false);
    assert_eq!(rt.state.route, Route::History);
    let sha = rt.state.commits[rt.state.history()[0]].sha.clone();
    rt.click(&format!("history/commit/{sha}"));
    run(&mut rt, 0.15);

    // Every mounted profiler element must fit inside the 960×600 window.
    for el in rt.elements() {
        if el.key.as_deref().is_some_and(|k| k.starts_with("profiler/")) {
            let right = el.rect[0] + el.rect[2];
            assert!(
                right <= 960.5,
                "profiler element {:?} overflowed 960px window: right={right}",
                el.key
            );
        }
    }

    // Verify profiler recorded History open + diff rendering.
    let snap = crate::profiler::snapshot();
    assert!(
        snap.events.iter().any(|e| e.name == "history::open"),
        "expected history::open event in profiler timeline"
    );

    // Cycle through every profiler tab cleanly.
    for tab in [
        crate::views::profiler::ProfilerTab::Flow,
        crate::views::profiler::ProfilerTab::HistoryDiff,
        crate::views::profiler::ProfilerTab::Hotspots,
        crate::views::profiler::ProfilerTab::Frames,
    ] {
        rt.state.profiler_ui.tab = tab;
        run(&mut rt, 0.05);
        assert!(rt.find("profiler/drawer").is_some());
    }

    // Close via the drawer's close button.
    rt.click("profiler/close");
    run(&mut rt, 0.05);
    assert!(!rt.state.profiler_ui.open);
    assert!(rt.find("profiler/drawer").is_none());
}
