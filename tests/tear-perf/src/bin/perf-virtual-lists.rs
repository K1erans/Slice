//! Tear model: Stateful correctness & virtualization oracle for Slice's virtualized lists:
//! - History commit list (500 commits) + History changed-files sidebar (184 files)
//! - Pull Requests changed-files sidebar (184 files across 23 folders, skipping folder headers)
//! - Branches sidebar (250 branches, with `rune::memo` + search filtering)
//!
//! Drives REAL UI widgets (`rt.click`, `rt.key`, `TextInput` typing, checkboxes, `Esc`/`Enter`)
//! and enforces on EVERY randomized step:
//! 1. Strict virtualization bounds: total mounted elements < 2,500 and each list mounts < 80 rows
//!    (never falls back to eager 184 / 250 / 500-row mounting).
//! 2. Every step completes in < 400 ms and `Esc` from an open commit settles in <= 6 frames.
//! 3. Full-list keyboard navigation (`Home`, `End`, `Up`, `Down`, `PageUp`, `PageDown`) lands on
//!    the exact expected item across the filtered list — reaching offscreen rows, wrapping around,
//!    skipping PR folder headers, and surviving `rune::memo` + search filter changes.
//! 4. Closing an open commit with `Esc` returns focus to that exact commit row and scrolls it
//!    into view (`visible[3] > 0.0`).
//! 5. Every mounted row matches the active filter (`search` / `unpushed_only` / `hide_viewed`),
//!    proving `virtual_rows_version` never leaves stale off-filter rows mounted.

use std::collections::HashSet;

use rune::{Key, KeyEvent, Mods, Runtime, TextEdit};
use serde::{Deserialize, Serialize};
use slice_tear_perf::state::{Branch, Commit, FileDiff, FileStat, PrFilter, Route, State};
use slice_tear_perf::views::pull_requests::PrTab;
use slice_tear_perf::{UiHandle, settle_timed, time_frame};
use tear_host::{Choice, Failure, Host, HostCtx, Hosts, Test, TestInfo, World, serve_tests};

const BUDGET_MS: f64 = 400.0;
const MAX_TOTAL_ELEMENTS: usize = 2_500;
const MAX_MOUNTED_ROWS: usize = 80;
const MAX_CLOSE_SETTLE_FRAMES: usize = 6;
const NUM_COMMITS: usize = 500;
const NUM_BRANCHES: usize = 250;
const NUM_FILES: usize = 184;

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(tag = "op")]
enum Step {
    // Surface switches
    ShowHistoryList,
    ShowBranches,
    ShowPrFiles,
    TogglePrGuided,

    // History 500-commit list & 184-file detail
    HistoryKeyHome,
    HistoryKeyEnd,
    HistoryKeyUp,
    HistoryKeyDown,
    HistoryKeyPageDown,
    HistoryKeyPageUp,
    HistoryOpenFocused,
    HistoryOpenDeepCommit,
    HistoryCloseEsc,
    HistoryFilterAlpha,
    HistoryFilterNone,
    HistoryFilterClear,
    HistoryToggleUnpushed,
    HistoryFileKeyEnd,
    HistoryFileKeyHome,
    HistoryFileKeyDown,

    // PR 184-file sidebar (driven through real UI controls)
    PrFileKeyHome,
    PrFileKeyEnd,
    PrFileKeyDown,
    PrFileKeyUp,
    PrFileToggleViewed,
    PrFileToggleHideViewed,
    PrFileFilterAlpha,
    PrFileShowAll,

    // Branches 250-branch sidebar (driven through real UI controls)
    BranchKeyHome,
    BranchKeyEnd,
    BranchKeyDown,
    BranchKeyUp,
    BranchFilterAlpha,
    BranchFilterClear,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Surface {
    HistoryList,
    HistoryDetail,
    Branches,
    PrFiles,
}

#[derive(Clone, Default)]
struct FilterOracle {
    branch_query: String,
    pr_query: String,
    pr_hide_viewed: bool,
    pr_viewed: HashSet<String>,
}

struct VirtualListsApp {
    ui: UiHandle,
    pr_num: u32,
    surface: Surface,
    detail_has_files: bool,
    oracle: FilterOracle,
}

fn ensure(name: &str, cond: bool, msg: impl Into<String>) -> Result<(), Failure> {
    if cond {
        Ok(())
    } else {
        Err(Failure::assert(name, msg))
    }
}

fn make_184_files() -> Vec<FileDiff> {
    (0..NUM_FILES)
        .map(|i| {
            let dir = format!("src/dir_{:02}", i / 8);
            let name = if i % 4 == 0 {
                format!("alpha_{i:03}.rs")
            } else {
                format!("file_{i:03}.rs")
            };
            FileDiff::new(
                &format!("{dir}/{name}"),
                &format!(
                    "@@ -1,3 +1,5 @@\n pub fn f_{i}() {{}}\n+pub fn added_a_{i}() {{}}\n+pub fn added_b_{i}() {{}}\n pub fn end_{i}() {{}}\n"
                ),
            )
        })
        .collect()
}

fn make_500_commits(big_files: &[FileDiff]) -> Vec<Commit> {
    let big_stats: Vec<FileStat> = big_files
        .iter()
        .map(|f| FileStat {
            path: f.path.clone(),
            additions: f.additions(),
            deletions: f.deletions(),
        })
        .collect();
    (0..NUM_COMMITS)
        .map(|i| {
            let summary = match i % 5 {
                0 => format!("Alpha subsystem update {i} (#{})", 200 + i),
                1 => format!("Beta pipeline refactor {i}"),
                _ => format!("Gamma maintenance commit {i}"),
            };
            let has_big_files = i == 0 || i == 400;
            Commit {
                sha: format!("{:040x}", i + 1),
                summary,
                description: format!("Body for commit {i} touching module_{}.", i % 17),
                author: if i % 2 == 0 { "Kieran Kearney".into() } else { "Alex Rivera".into() },
                author_initials: if i % 2 == 0 { "KK".into() } else { "AR".into() },
                age: format!("{} hours ago", i + 1),
                unpushed: i < 3,
                tags: if i % 50 == 0 { vec![format!("v1.{}", i / 50)] } else { Vec::new() },
                files: if has_big_files { big_files.to_vec() } else { Vec::new() },
                stats: Some(if has_big_files {
                    big_stats.clone()
                } else {
                    vec![FileStat {
                        path: format!("src/mod_{i}.rs"),
                        additions: i % 30 + 1,
                        deletions: i % 9,
                    }]
                }),
            }
        })
        .collect()
}

fn make_250_branches() -> Vec<Branch> {
    (0..NUM_BRANCHES)
        .map(|i| {
            let name = if i == 0 {
                "feat/main-work".into()
            } else if i == 1 {
                "main".into()
            } else if i % 4 == 1 {
                format!("feat/alpha-{i:03}")
            } else if i % 4 == 2 {
                format!("fix/beta-{i:03}")
            } else {
                format!("chore/gamma-{i:03}")
            };
            Branch {
                name,
                ahead: if i == 0 { 3 } else { i % 4 },
                behind: i % 3,
                published: i % 2 == 0,
                last_commit_summary: format!("Tip of branch {i}"),
                last_commit_age: format!("{} hours ago", i + 1),
                author: "Kieran Kearney".into(),
                pull_request: None,
            }
        })
        .collect()
}

fn focused_key(rt: &Runtime<State>) -> Option<String> {
    rt.elements()
        .into_iter()
        .find(|e| e.focused && !e.exiting)
        .and_then(|e| e.key)
}

fn row_visible(rt: &Runtime<State>, key: &str) -> bool {
    rt.elements()
        .into_iter()
        .find(|e| !e.exiting && e.key.as_deref() == Some(key))
        .is_some_and(|e| e.visible[3] > 0.0)
}

fn set_input_text(rt: &mut Runtime<State>, input_key: &str, value: &str) -> f64 {
    rt.click(input_key);
    let (_, click_ms) = time_frame(rt, 1.0 / 60.0);
    let select_all = Mods { cmd: true, ctrl: true, ..Mods::default() };
    rt.key(KeyEvent { key: Key::Command('a'), mods: select_all });
    rt.key(KeyEvent { key: Key::Backspace, mods: Mods::default() });
    if !value.is_empty() {
        rt.key(KeyEvent { key: Key::Text(value.into()), mods: Mods::default() });
    }
    let (_, _, max_ms, _) = settle_timed(rt, 6);
    click_ms.max(max_ms)
}

fn visible_history_indices(s: &State) -> Vec<usize> {
    let q = s.history_ui.search.text.trim().to_lowercase();
    let unpushed_only = s.history_ui.unpushed_only;
    s.history()
        .into_iter()
        .filter(|&i| {
            let c = &s.commits[i];
            let matches_q = q.is_empty()
                || c.summary.to_lowercase().contains(&q)
                || c.author.to_lowercase().contains(&q)
                || c.sha.to_lowercase().starts_with(&q)
                || c.file_stats()
                    .is_some_and(|files| files.iter().any(|f| f.path.to_lowercase().contains(&q)));
            matches_q && (!unpushed_only || s.is_unpushed(c))
        })
        .collect()
}

fn visible_branch_indices(s: &State, query: &str) -> Vec<usize> {
    let q = query.trim().to_lowercase();
    s.branches
        .iter()
        .enumerate()
        .filter(|(_, b)| b.name.to_lowercase().contains(&q))
        .map(|(i, _)| i)
        .collect()
}

fn visible_pr_file_indices(s: &State, pr_num: u32, oracle: &FilterOracle) -> Vec<usize> {
    let Some(pr) = s.pull_requests.iter().find(|p| p.number == pr_num) else {
        return Vec::new();
    };
    let q = oracle.pr_query.trim().to_lowercase();
    pr.files
        .iter()
        .enumerate()
        .filter(|(_, f)| {
            (!oracle.pr_hide_viewed || !oracle.pr_viewed.contains(&f.path))
                && f.path.to_lowercase().contains(&q)
        })
        .map(|(i, _)| i)
        .collect()
}

fn focus_key_and_settle(rt: &mut Runtime<State>, key: &str) {
    let k = key.to_owned();
    rt.update(move |_, tx| {
        tx.scroll_into_view(k.clone());
        tx.focus_when_shown(k, false);
    });
    settle_timed(rt, 10);
}

fn nav_target(pos: usize, len: usize, key: Key) -> usize {
    match key {
        Key::Home => 0,
        Key::End => len - 1,
        Key::Up => (pos + len - 1) % len,
        Key::Down => (pos + 1) % len,
        Key::PageUp => pos.saturating_sub(10),
        Key::PageDown => (pos + 10).min(len - 1),
        _ => pos,
    }
}

struct StepOutcome {
    op_name: &'static str,
    elapsed_ms: f64,
    frame_ms: f64,
    settle_frames: Option<usize>,
    total_elements: usize,
    mounted_history_rows: usize,
    mounted_history_file_rows: usize,
    mounted_pr_file_rows: usize,
    mounted_branch_rows: usize,
    nav_check: Option<(String, Option<String>, bool)>,
    close_check: Option<(String, Option<String>, bool, bool)>,
    stale_mounted_row: Option<String>,
    new_surface: Surface,
    detail_has_files: bool,
    oracle: FilterOracle,
}

struct PerfVirtualLists;

impl Host for PerfVirtualLists {
    type App = VirtualListsApp;
    type Action = Step;
    type Reply = ();
    type Snap = ();

    fn open(&self, _: &HostCtx) -> Result<VirtualListsApp, Failure> {
        slice_tear_perf::profiler::set_recording(false);
        slice_tear_perf::profiler::clear();

        let big_files = make_184_files();
        let commits = make_500_commits(&big_files);
        let branches = make_250_branches();
        let ui = UiHandle::spawn();

        let pr_num = ui.run(move |rt| {
            slice_tear_perf::views::diff::model::clear_cache_with_reason("tear_vlists_open");
            rt.state.commits = commits;
            rt.state.branches = branches;
            rt.state.current_branch = 0;
            let pr_num = rt.state.pull_requests[0].number;
            rt.state.pull_requests[0].files = big_files;
            rt.state.route = Route::History;
            rt.state.history_ui.open = None;
            settle_timed(rt, 8);
            pr_num
        });

        Ok(VirtualListsApp {
            ui,
            pr_num,
            surface: Surface::HistoryList,
            detail_has_files: false,
            oracle: FilterOracle::default(),
        })
    }

    fn act(&self, app: &mut VirtualListsApp, step: Step, ctx: &HostCtx) -> Result<(), Failure> {
        let planted_stale_nav = ctx.bug.as_deref() == Some("stale-nav-target");
        let pr_num = app.pr_num;
        let mut oracle = app.oracle.clone();

        let out = app.ui.run(move |rt| {
            let mut settle_frames = None;
            let mut nav_check: Option<(String, Option<String>, bool)> = None;
            let mut close_check: Option<(String, Option<String>, bool, bool)> = None;

            let action_t0 = std::time::Instant::now();
            let (op_name, frame_ms) = match step {
                Step::ShowHistoryList => {
                    rt.update(|s, tx| {
                        tx.instant();
                        s.route = Route::History;
                        s.history_ui.open = None;
                    });
                    let (_, ms) = time_frame(rt, 1.0 / 60.0);
                    ("show-history-list", ms)
                }
                Step::ShowBranches => {
                    oracle.branch_query.clear();
                    rt.update(|s, tx| {
                        tx.instant();
                        slice_tear_perf::views::branch::show_branches(s, tx);
                    });
                    let (_, ms) = time_frame(rt, 1.0 / 60.0);
                    ("show-branches", ms)
                }
                Step::ShowPrFiles => {
                    rt.update(move |s, tx| {
                        tx.instant();
                        s.selected_pr = Some(pr_num);
                        s.route = Route::PullRequests(PrFilter::All);
                        s.prs_ui.tab = PrTab::Files;
                    });
                    let (_, ms1) = time_frame(rt, 1.0 / 60.0);
                    let (_, ms2) = time_frame(rt, 1.0 / 60.0);
                    ("show-pr-files", ms1 + ms2)
                }
                Step::TogglePrGuided => {
                    rt.update(|s, tx| {
                        tx.instant();
                        s.prs_ui.tab = match s.prs_ui.tab {
                            PrTab::Files => PrTab::Guided,
                            _ => PrTab::Files,
                        };
                    });
                    let (_, ms) = time_frame(rt, 1.0 / 60.0);
                    ("toggle-pr-guided", ms)
                }
                Step::HistoryKeyHome
                | Step::HistoryKeyEnd
                | Step::HistoryKeyUp
                | Step::HistoryKeyDown
                | Step::HistoryKeyPageDown
                | Step::HistoryKeyPageUp => {
                    let key = match step {
                        Step::HistoryKeyHome => Key::Home,
                        Step::HistoryKeyEnd => Key::End,
                        Step::HistoryKeyUp => Key::Up,
                        Step::HistoryKeyDown => Key::Down,
                        Step::HistoryKeyPageDown => Key::PageDown,
                        Step::HistoryKeyPageUp => Key::PageUp,
                        _ => unreachable!(),
                    };
                    let vis = visible_history_indices(&rt.state);
                    let mut ms = 0.0;
                    if !vis.is_empty() {
                        let cur_pos = focused_key(rt)
                            .and_then(|k| k.strip_prefix("history/commit/").map(str::to_owned))
                            .and_then(|sha| vis.iter().position(|&i| rt.state.commits[i].sha == sha));
                        let start_pos = match cur_pos {
                            Some(p) => p,
                            None => {
                                let first_key = format!("history/commit/{}", rt.state.commits[vis[0]].sha);
                                focus_key_and_settle(rt, &first_key);
                                0
                            }
                        };
                        let expected_pos = nav_target(start_pos, vis.len(), key.clone());
                        let expected_key =
                            format!("history/commit/{}", rt.state.commits[vis[expected_pos]].sha);

                        // Planted fault: degrade `End` into `PageDown` so the app stops partway
                        // down the mounted window instead of reaching the true last row.
                        let sent_key = if planted_stale_nav && key == Key::End {
                            Key::PageDown
                        } else {
                            key
                        };
                        rt.key(KeyEvent { key: sent_key, mods: Mods::default() });
                        let (_, _, max_ms, _) = settle_timed(rt, 10);
                        ms = max_ms;
                        let actual = focused_key(rt);
                        let vis_ok = row_visible(rt, &expected_key);
                        nav_check = Some((expected_key, actual, vis_ok));
                    }
                    ("history-key-nav", ms)
                }
                Step::HistoryOpenFocused => {
                    let vis = visible_history_indices(&rt.state);
                    let mut ms = 0.0;
                    if !vis.is_empty() {
                        let cur_sha = focused_key(rt)
                            .and_then(|k| k.strip_prefix("history/commit/").map(str::to_owned))
                            .filter(|sha| vis.iter().any(|&i| rt.state.commits[i].sha == *sha));
                        let target_sha = match cur_sha {
                            Some(s) => s,
                            None => {
                                let sha = rt.state.commits[vis[0]].sha.clone();
                                focus_key_and_settle(rt, &format!("history/commit/{sha}"));
                                sha
                            }
                        };
                        rt.key(KeyEvent { key: Key::Enter, mods: Mods::default() });
                        let (_, first_ms, _, _) = settle_timed(rt, 6);
                        ms = first_ms;
                        nav_check = Some((
                            target_sha,
                            rt.state.history_ui.open.clone(),
                            rt.state.history_ui.open.is_some(),
                        ));
                    }
                    ("history-open-focused", ms)
                }
                Step::HistoryOpenDeepCommit => {
                    // Open commit #400 (which has 184 changed files) to test deep close/focus + files_pane.
                    let sha = rt.state.commits[400].sha.clone();
                    rt.update(move |s, tx| {
                        tx.instant();
                        s.history_ui.search.clear();
                        s.history_ui.unpushed_only = false;
                        s.history_ui.selected = Some(sha.clone());
                        s.history_ui.open = Some(sha);
                    });
                    let (_, ms1) = time_frame(rt, 1.0 / 60.0);
                    let (_, ms2) = time_frame(rt, 1.0 / 60.0);
                    ("history-open-deep-400", ms1 + ms2)
                }
                Step::HistoryCloseEsc => {
                    let closed_sha = rt.state.history_ui.open.clone();
                    rt.key(KeyEvent { key: Key::Escape, mods: Mods::default() });
                    let (frames, _, max_ms, _) = settle_timed(rt, 16);
                    settle_frames = Some(frames);
                    if let Some(sha) = closed_sha {
                        let expected_key = format!("history/commit/{sha}");
                        let actual = focused_key(rt);
                        let visible_ok = row_visible(rt, &expected_key);
                        close_check = Some((
                            expected_key,
                            actual,
                            visible_ok,
                            rt.state.history_ui.open.is_none(),
                        ));
                    }
                    ("history-close-esc", max_ms)
                }
                Step::HistoryFilterAlpha => {
                    rt.update(|s, _| s.history_ui.search = TextEdit::new("alpha"));
                    let (_, ms) = time_frame(rt, 1.0 / 60.0);
                    ("history-filter-alpha", ms)
                }
                Step::HistoryFilterNone => {
                    rt.update(|s, _| s.history_ui.search = TextEdit::new("zzzz_no_match"));
                    let (_, ms) = time_frame(rt, 1.0 / 60.0);
                    ("history-filter-none", ms)
                }
                Step::HistoryFilterClear => {
                    rt.update(|s, _| {
                        s.history_ui.search.clear();
                        s.history_ui.unpushed_only = false;
                    });
                    let (_, ms) = time_frame(rt, 1.0 / 60.0);
                    ("history-filter-clear", ms)
                }
                Step::HistoryToggleUnpushed => {
                    rt.update(|s, _| s.history_ui.unpushed_only ^= true);
                    let (_, ms) = time_frame(rt, 1.0 / 60.0);
                    ("history-toggle-unpushed", ms)
                }
                Step::HistoryFileKeyEnd | Step::HistoryFileKeyHome | Step::HistoryFileKeyDown => {
                    let key = match step {
                        Step::HistoryFileKeyEnd => Key::End,
                        Step::HistoryFileKeyHome => Key::Home,
                        Step::HistoryFileKeyDown => Key::Down,
                        _ => unreachable!(),
                    };
                    let mut ms = 0.0;
                    if let Some(sha) = rt.state.history_ui.open.clone()
                        && let Some(c) = rt.state.commits.iter().find(|c| c.sha == sha)
                        && c.files.len() > 1
                    {
                        let file_ids: Vec<String> = c
                            .files
                            .iter()
                            .map(|f| format!("{}:{}", c.sha, f.path))
                            .collect();
                        let file_keys: Vec<String> = file_ids
                            .iter()
                            .map(|id| format!("history/files/{id}"))
                            .collect();
                        let cur_pos = focused_key(rt)
                            .and_then(|fk| file_keys.iter().position(|k| k == &fk));
                        let start_pos = match cur_pos {
                            Some(p) => p,
                            None => {
                                focus_key_and_settle(rt, &file_keys[0]);
                                0
                            }
                        };
                        let expected_pos = nav_target(start_pos, file_keys.len(), key.clone());
                        let expected_id = file_ids[expected_pos].clone();
                        let expected_key = file_keys[expected_pos].clone();
                        let expected_diff_key = format!("history/file/{expected_id}");
                        // Collapse the target file beforehand so navigation must expand it as well
                        // as scroll the separate diff pane to its header.
                        let collapse_id = expected_id.clone();
                        rt.update(move |s, _| {
                            s.history_ui.collapsed.insert(collapse_id);
                        });
                        time_frame(rt, 1.0 / 60.0);
                        rt.key(KeyEvent { key, mods: Mods::default() });
                        let (_, _, max_ms, _) = settle_timed(rt, 10);
                        ms = max_ms;
                        let actual = focused_key(rt);
                        let expanded_ok = !rt.state.history_ui.collapsed.contains(&expected_id);
                        let diff_vis_ok = row_visible(rt, &expected_diff_key);
                        let vis_ok = row_visible(rt, &expected_key) && expanded_ok && diff_vis_ok;
                        nav_check = Some((expected_key, actual, vis_ok));
                    }
                    ("history-file-key-nav", ms)
                }
                Step::PrFileKeyHome
                | Step::PrFileKeyEnd
                | Step::PrFileKeyDown
                | Step::PrFileKeyUp => {
                    let key = match step {
                        Step::PrFileKeyHome => Key::Home,
                        Step::PrFileKeyEnd => Key::End,
                        Step::PrFileKeyDown => Key::Down,
                        Step::PrFileKeyUp => Key::Up,
                        _ => unreachable!(),
                    };
                    let vis = visible_pr_file_indices(&rt.state, pr_num, &oracle);
                    let mut ms = 0.0;
                    if !vis.is_empty() {
                        let cur_pos = focused_key(rt)
                            .and_then(|k| k.strip_prefix("prs/path/").and_then(|s| s.parse::<usize>().ok()))
                            .and_then(|fi| vis.iter().position(|&v| v == fi));
                        let start_pos = match cur_pos {
                            Some(p) => p,
                            None => {
                                let first_key = format!("prs/path/{}", vis[0]);
                                focus_key_and_settle(rt, &first_key);
                                focused_key(rt)
                                    .and_then(|k| k.strip_prefix("prs/path/").and_then(|s| s.parse::<usize>().ok()))
                                    .and_then(|fi| vis.iter().position(|&v| v == fi))
                                    .unwrap_or(0)
                            }
                        };
                        let expected_pos = nav_target(start_pos, vis.len(), key.clone());
                        let expected_fi = vis[expected_pos];
                        let expected_key = format!("prs/path/{expected_fi}");

                        let sent_key = if planted_stale_nav && key == Key::End {
                            Key::PageDown
                        } else {
                            key
                        };
                        rt.key(KeyEvent { key: sent_key, mods: Mods::default() });
                        let (_, _, max_ms, _) = settle_timed(rt, 10);
                        ms = max_ms;
                        let actual = focused_key(rt);
                        let vis_ok = row_visible(rt, &expected_key);
                        nav_check = Some((expected_key, actual, vis_ok));
                    }
                    ("pr-file-key-nav", ms)
                }
                Step::PrFileToggleViewed => {
                    let vis = visible_pr_file_indices(&rt.state, pr_num, &oracle);
                    let mut ms = 0.0;
                    if let Some(&fi) = vis.first() {
                        let row_k = format!("prs/path/{fi}");
                        if rt.find(&format!("prs/viewed/{fi}")).is_none() {
                            focus_key_and_settle(rt, &row_k);
                        }
                        let path = rt
                            .state
                            .pull_requests
                            .iter()
                            .find(|p| p.number == pr_num)
                            .and_then(|p| p.files.get(fi))
                            .map(|f| f.path.clone());
                        if let Some(path) = path {
                            rt.click(&format!("prs/viewed/{fi}"));
                            let (_, fms) = time_frame(rt, 1.0 / 60.0);
                            ms = fms;
                            if !oracle.pr_viewed.remove(&path) {
                                oracle.pr_viewed.insert(path);
                            }
                        }
                    }
                    ("pr-file-toggle-viewed", ms)
                }
                Step::PrFileToggleHideViewed => {
                    rt.click("prs/hide-viewed");
                    let (_, ms) = time_frame(rt, 1.0 / 60.0);
                    oracle.pr_hide_viewed ^= true;
                    ("pr-file-toggle-hide-viewed", ms)
                }
                Step::PrFileFilterAlpha => {
                    let ms = set_input_text(rt, "prs/file-search", "alpha");
                    oracle.pr_query = "alpha".into();
                    ("pr-file-filter-alpha", ms)
                }
                Step::PrFileShowAll => {
                    rt.click("prs/show-all");
                    let (_, _, max_ms, _) = settle_timed(rt, 6);
                    oracle.pr_query.clear();
                    oracle.pr_hide_viewed = false;
                    ("pr-file-show-all", max_ms)
                }
                Step::BranchKeyHome
                | Step::BranchKeyEnd
                | Step::BranchKeyDown
                | Step::BranchKeyUp => {
                    let key = match step {
                        Step::BranchKeyHome => Key::Home,
                        Step::BranchKeyEnd => Key::End,
                        Step::BranchKeyDown => Key::Down,
                        Step::BranchKeyUp => Key::Up,
                        _ => unreachable!(),
                    };
                    let vis = visible_branch_indices(&rt.state, &oracle.branch_query);
                    let mut ms = 0.0;
                    if !vis.is_empty() {
                        let cur_pos = focused_key(rt)
                            .and_then(|k| k.strip_prefix("branch/row/").and_then(|s| s.parse::<usize>().ok()))
                            .and_then(|bi| vis.iter().position(|&v| v == bi));
                        let start_pos = match cur_pos {
                            Some(p) => p,
                            None => {
                                let target_bi = match rt.state.route {
                                    Route::Branch(i) if vis.contains(&i) => i,
                                    _ => vis[0],
                                };
                                focus_key_and_settle(rt, &format!("branch/row/{target_bi}"));
                                focused_key(rt)
                                    .and_then(|k| k.strip_prefix("branch/row/").and_then(|s| s.parse::<usize>().ok()))
                                    .and_then(|bi| vis.iter().position(|&v| v == bi))
                                    .unwrap_or(0)
                            }
                        };
                        let expected_pos = nav_target(start_pos, vis.len(), key.clone());
                        let expected_bi = vis[expected_pos];
                        let expected_key = format!("branch/row/{expected_bi}");

                        let sent_key = if planted_stale_nav && key == Key::End {
                            Key::PageDown
                        } else {
                            key
                        };
                        rt.key(KeyEvent { key: sent_key, mods: Mods::default() });
                        let (_, _, max_ms, _) = settle_timed(rt, 10);
                        ms = max_ms;
                        let actual = focused_key(rt);
                        let route_ok = rt.state.route == Route::Branch(expected_bi);
                        let vis_ok = row_visible(rt, &expected_key) && route_ok;
                        nav_check = Some((expected_key, actual, vis_ok));
                    }
                    ("branch-key-nav", ms)
                }
                Step::BranchFilterAlpha => {
                    let ms = set_input_text(rt, "branch/search", "alpha");
                    oracle.branch_query = "alpha".into();
                    ("branch-filter-alpha", ms)
                }
                Step::BranchFilterClear => {
                    let ms = set_input_text(rt, "branch/search", "");
                    oracle.branch_query.clear();
                    ("branch-filter-clear", ms)
                }
            };
            let elapsed_ms = action_t0.elapsed().as_secs_f64() * 1000.0;

            // Inspect mounted DOM elements and verify virtualization + filter freshness invariants.
            let els = rt.elements();
            let total_elements = els.len();
            let mut mounted_history_rows = 0usize;
            let mut mounted_history_file_rows = 0usize;
            let mut mounted_pr_file_rows = 0usize;
            let mut mounted_branch_rows = 0usize;
            let mut stale_mounted_row = None;

            let valid_history: HashSet<&str> = visible_history_indices(&rt.state)
                .into_iter()
                .map(|i| rt.state.commits[i].sha.as_str())
                .collect();
            let valid_branches: HashSet<usize> =
                visible_branch_indices(&rt.state, &oracle.branch_query).into_iter().collect();
            let valid_pr_files: HashSet<usize> =
                visible_pr_file_indices(&rt.state, pr_num, &oracle).into_iter().collect();

            for e in &els {
                if e.exiting {
                    continue;
                }
                let Some(k) = e.key.as_deref() else { continue };
                if let Some(sha) = k.strip_prefix("history/commit/") {
                    mounted_history_rows += 1;
                    if !valid_history.contains(sha) && stale_mounted_row.is_none() {
                        stale_mounted_row = Some(format!("stale history row {k} does not match filter"));
                    }
                } else if k.starts_with("history/files/") {
                    mounted_history_file_rows += 1;
                } else if let Some(idx_s) = k.strip_prefix("prs/path/") {
                    mounted_pr_file_rows += 1;
                    if let Ok(fi) = idx_s.parse::<usize>()
                        && !valid_pr_files.contains(&fi)
                        && stale_mounted_row.is_none()
                    {
                        stale_mounted_row = Some(format!("stale PR file row {k} does not match filter"));
                    }
                } else if let Some(idx_s) = k.strip_prefix("branch/row/") {
                    mounted_branch_rows += 1;
                    if let Ok(bi) = idx_s.parse::<usize>()
                        && !valid_branches.contains(&bi)
                        && stale_mounted_row.is_none()
                    {
                        stale_mounted_row = Some(format!("stale branch row {k} does not match filter"));
                    }
                }
            }

            let new_surface = match rt.state.route {
                Route::History => {
                    if rt.state.history_ui.open.is_some() {
                        Surface::HistoryDetail
                    } else {
                        Surface::HistoryList
                    }
                }
                Route::Branch(_) => Surface::Branches,
                Route::PullRequests(_) => Surface::PrFiles,
                _ => Surface::HistoryList,
            };
            let detail_has_files = rt.state.history_ui.open.as_deref().is_some_and(|sha| {
                rt.state
                    .commits
                    .iter()
                    .find(|c| c.sha == sha)
                    .is_some_and(|c| c.files.len() > 1)
            });

            StepOutcome {
                op_name,
                elapsed_ms,
                frame_ms,
                settle_frames,
                total_elements,
                mounted_history_rows,
                mounted_history_file_rows,
                mounted_pr_file_rows,
                mounted_branch_rows,
                nav_check,
                close_check,
                stale_mounted_row,
                new_surface,
                detail_has_files,
                oracle,
            }
        });

        app.surface = out.new_surface;
        app.detail_has_files = out.detail_has_files;
        app.oracle = out.oracle;

        // Invariant 1: Complete-action wall-clock latency budget (including focus prep, inputs, and all frames).
        ensure(
            "response-under-budget",
            out.elapsed_ms < BUDGET_MS,
            format!(
                "{} took {:.1} ms total (frame diag {:.1} ms, budget {:.1} ms)",
                out.op_name, out.elapsed_ms, out.frame_ms, BUDGET_MS
            ),
        )?;

        // Invariant 2: Strict virtualization bounds across all 4 lists.
        ensure(
            "virtualized-element-bound",
            out.total_elements < MAX_TOTAL_ELEMENTS
                && out.mounted_history_rows < MAX_MOUNTED_ROWS
                && out.mounted_history_file_rows < MAX_MOUNTED_ROWS
                && out.mounted_pr_file_rows < MAX_MOUNTED_ROWS
                && out.mounted_branch_rows < MAX_MOUNTED_ROWS,
            format!(
                "{} exceeded virtualization bounds: total={} (max {MAX_TOTAL_ELEMENTS}), history={}, hist_files={}, pr_files={}, branches={} (max {MAX_MOUNTED_ROWS})",
                out.op_name,
                out.total_elements,
                out.mounted_history_rows,
                out.mounted_history_file_rows,
                out.mounted_pr_file_rows,
                out.mounted_branch_rows
            ),
        )?;

        // Invariant 3: Keyboard navigation reaches exact target row (offscreen, wrapped, filtered).
        if let Some((expected, actual, vis_ok)) = out.nav_check {
            ensure(
                "keyboard-nav-target-exact",
                actual.as_deref() == Some(expected.as_str()) && vis_ok,
                format!(
                    "{}: expected focused/selected {:?} (visible & synced), got {:?} (vis_ok={vis_ok})",
                    out.op_name, expected, actual
                ),
            )?;
        }

        // Invariant 4: Esc from open commit returns focus, scrolls into view, and settles fast.
        if let Some(frames) = out.settle_frames {
            ensure(
                "close-settle-fast",
                frames <= MAX_CLOSE_SETTLE_FRAMES,
                format!("{} took {frames} frames to settle (max {MAX_CLOSE_SETTLE_FRAMES})", out.op_name),
            )?;
        }
        if let Some((expected, actual, visible_ok, closed_ok)) = out.close_check {
            ensure(
                "history-close-focus-and-visible",
                closed_ok && actual.as_deref() == Some(expected.as_str()) && visible_ok,
                format!(
                    "{}: closed={closed_ok}, expected focus {:?} in view, got {:?} (visible={visible_ok})",
                    out.op_name, expected, actual
                ),
            )?;
        }

        // Invariant 5: Every mounted row matches the active filter (no stale virtual_rows_version).
        ensure(
            "filtered-rows-match-query",
            out.stale_mounted_row.is_none(),
            out.stale_mounted_row.unwrap_or_default(),
        )?;

        Ok(())
    }
}

impl Test for PerfVirtualLists {
    type State = ();
    type Action = Step;

    fn info(&self) -> TestInfo {
        TestInfo {
            id: "perf-virtual-lists".into(),
            description: Some(
                "Virtualized History (500 commits + 184 files), PR Files (184 files), and Branches (250 branches) keep bounded elements, fresh filters, and exact keyboard nav"
                    .into(),
            ),
            max_steps: Some(16),
            bug: Some("stale-nav-target".into()),
            hosts: vec!["ui".into()],
            services: None,
            concurrency: None,
            allow_pending: None,
            processes: None,
        }
    }

    fn state(&self) {}

    fn hosts(&self) -> Hosts {
        Hosts::new().host("ui", PerfVirtualLists)
    }

    fn choices(&self, w: &World<'_, ()>) -> Vec<Choice<Step>> {
        let app = w.app::<VirtualListsApp>("ui");
        let mut out = vec![
            Choice::exact(Step::ShowHistoryList),
            Choice::exact(Step::ShowBranches),
            Choice::exact(Step::ShowPrFiles),
        ];
        match app.surface {
            Surface::HistoryList => {
                out.extend([
                    Choice::exact(Step::HistoryKeyHome),
                    Choice::exact(Step::HistoryKeyEnd),
                    Choice::exact(Step::HistoryKeyUp),
                    Choice::exact(Step::HistoryKeyDown),
                    Choice::exact(Step::HistoryKeyPageDown),
                    Choice::exact(Step::HistoryKeyPageUp),
                    Choice::exact(Step::HistoryOpenFocused),
                    Choice::exact(Step::HistoryOpenDeepCommit),
                    Choice::exact(Step::HistoryFilterAlpha),
                    Choice::exact(Step::HistoryFilterNone),
                    Choice::exact(Step::HistoryFilterClear),
                    Choice::exact(Step::HistoryToggleUnpushed),
                ]);
            }
            Surface::HistoryDetail => {
                out.push(Choice::exact(Step::HistoryCloseEsc));
                if app.detail_has_files {
                    out.extend([
                        Choice::exact(Step::HistoryFileKeyEnd),
                        Choice::exact(Step::HistoryFileKeyHome),
                        Choice::exact(Step::HistoryFileKeyDown),
                    ]);
                }
            }
            Surface::PrFiles => {
                out.extend([
                    Choice::exact(Step::TogglePrGuided),
                    Choice::exact(Step::PrFileKeyHome),
                    Choice::exact(Step::PrFileKeyEnd),
                    Choice::exact(Step::PrFileKeyDown),
                    Choice::exact(Step::PrFileKeyUp),
                    Choice::exact(Step::PrFileToggleViewed),
                    Choice::exact(Step::PrFileToggleHideViewed),
                    Choice::exact(Step::PrFileFilterAlpha),
                    Choice::exact(Step::PrFileShowAll),
                ]);
            }
            Surface::Branches => {
                out.extend([
                    Choice::exact(Step::BranchKeyHome),
                    Choice::exact(Step::BranchKeyEnd),
                    Choice::exact(Step::BranchKeyDown),
                    Choice::exact(Step::BranchKeyUp),
                    Choice::exact(Step::BranchFilterAlpha),
                    Choice::exact(Step::BranchFilterClear),
                ]);
            }
        }
        out
    }

    fn act(&self, w: &mut World<'_, ()>, action: Step) -> Result<(), Failure> {
        w.send("ui", action);
        Ok(())
    }
}

fn main() -> std::io::Result<()> {
    serve_tests(vec![Box::new(PerfVirtualLists)])
}
