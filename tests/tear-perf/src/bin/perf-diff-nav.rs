//! Tear model: Full-app stateful navigation, scrolling, mode switching, file collapsing,
//! and profiler toggling across big diffs (69 files, ~23,000 lines, modeled on `83a514d`).
//!
//! Enforces on EVERY randomized step:
//! 1. Every user response (open, scroll, toggle collapse, Unified <-> Split, close/leave)
//!    completes in < 400 ms (scrolling < 150 ms).
//! 2. Closing/leaving a big diff settles in <= 6 frames and < 400 ms total (`tx.instant()`).
//! 3. Mounted DOM element count stays strictly bounded (< 4,000 elements vs ~233,000 unvirtualized),
//!    proving virtualization never silently falls back to eager rendering.
//! 4. Toggling the in-app profiler keeps `profiler_ui.open` consistent across route switches.

use serde::{Deserialize, Serialize};
use slice_tear_perf::state::{Commit, DiffMode, PrFilter, Route, Stash};
use slice_tear_perf::views::profiler::ProfilerTab;
use slice_tear_perf::views::pull_requests::PrTab;
use slice_tear_perf::{UiHandle, load_big_patch, settle_timed, time_frame};
use tear_host::{Choice, Failure, Host, HostCtx, Hosts, Test, TestInfo, World, serve_tests};

const BUDGET_MS: f64 = 400.0;
const SCROLL_BUDGET_MS: f64 = 150.0;
const MAX_MOUNTED_ELEMENTS: usize = 4_000;
const MAX_CLOSE_SETTLE_FRAMES: usize = 6;

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(tag = "op")]
enum Step {
    OpenHistoryBig,
    CloseHistory,
    OpenPrFilesBig,
    LeavePrFilesToConversation,
    OpenStashesBig,
    OpenChanges,
    ToggleDiffMode,
    ScrollDown,
    ScrollUp,
    ToggleCollapseFirstFile,
    ToggleProfiler,
    CycleProfilerTab,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Surface {
    HistoryList,
    HistoryBig,
    PrFilesBig,
    PrConversation,
    StashesBig,
    Changes,
}

struct NavApp {
    ui: UiHandle,
    big_sha: String,
    first_file_path: String,
    big_pr_num: u32,
    surface: Surface,
    profiler_open: bool,
}

fn ensure(name: &str, cond: bool, msg: impl Into<String>) -> Result<(), Failure> {
    if cond {
        Ok(())
    } else {
        Err(Failure::assert(name, msg))
    }
}

struct PerfDiffNav;

impl Host for PerfDiffNav {
    type App = NavApp;
    type Action = Step;
    type Reply = ();
    type Snap = ();

    fn open(&self, _: &HostCtx) -> Result<NavApp, Failure> {
        slice_tear_perf::profiler::set_recording(false);
        slice_tear_perf::profiler::clear();

        let (big_sha, big_files) = load_big_patch();
        let first_file_path = big_files[0].path.clone();
        let ui = UiHandle::spawn();

        let sha_for_init = big_sha.clone();
        let big_pr_num = ui.run(move |rt| {
            slice_tear_perf::views::diff::model::clear_cache_with_reason("tear_nav_open");
            rt.state.commits.insert(
                0,
                Commit {
                    sha: sha_for_init,
                    summary: "Merge pull request #55 from K1erans/api-bot/v1".into(),
                    description: "Big 69-file commit for Tear navigation model".into(),
                    author: "Kieran".into(),
                    author_initials: "KI".into(),
                    age: "1 hour ago".into(),
                    unpushed: false,
                    tags: Vec::new(),
                    files: big_files.clone(),
                    stats: None,
                },
            );
            let big_pr_num = rt.state.pull_requests[0].number;
            rt.state.pull_requests[0].files = big_files.clone();
            rt.state.stashes.insert(
                0,
                Stash {
                    index: 0,
                    message: "WIP: huge 69-file stash".into(),
                    branch: "main".into(),
                    age: "just now".into(),
                    files: big_files,
                },
            );
            rt.state.route = Route::History;
            rt.state.history_ui.open = None;
            settle_timed(rt, 6);
            big_pr_num
        });

        Ok(NavApp {
            ui,
            big_sha,
            first_file_path,
            big_pr_num,
            surface: Surface::HistoryList,
            profiler_open: false,
        })
    }

    fn act(&self, app: &mut NavApp, step: Step, ctx: &HostCtx) -> Result<(), Failure> {
        let injected_stall = ctx.bug.as_deref() == Some("exceed-budget");
        let sha = app.big_sha.clone();
        let first_id = format!("{}:{}", app.big_sha, app.first_file_path);
        let big_pr_num = app.big_pr_num;

        let next_profiler_open = if matches!(step, Step::ToggleProfiler) {
            !app.profiler_open
        } else {
            app.profiler_open
        };

        let (op_name, elapsed_ms, settle_frames, mounted, actual_profiler_open): (
            &'static str,
            f64,
            Option<usize>,
            usize,
            bool,
        ) = app.ui.run(move |rt| {
            let (op_name, elapsed_ms, settle_frames) = match step {
                Step::OpenHistoryBig => {
                    rt.update(move |s, tx| {
                        s.route = Route::History;
                        s.history_ui.open = Some(sha);
                        tx.instant();
                    });
                    let (_, ms1) = time_frame(rt, 1.0 / 60.0);
                    let (_, ms2) = time_frame(rt, 1.0 / 60.0);
                    ("open-history-big", ms1 + ms2, None)
                }
                Step::CloseHistory => {
                    rt.click("history/back");
                    let (frames, _first, _max, total_ms) = settle_timed(rt, 30);
                    ("close-history", total_ms, Some(frames))
                }
                Step::OpenPrFilesBig => {
                    rt.update(move |s, tx| {
                        s.route = Route::PullRequests(PrFilter::All);
                        s.selected_pr = Some(big_pr_num);
                        s.prs_ui.tab = PrTab::Files;
                        tx.instant();
                    });
                    let (_, ms1) = time_frame(rt, 1.0 / 60.0);
                    let (_, ms2) = time_frame(rt, 1.0 / 60.0);
                    ("open-pr-files-big", ms1 + ms2, None)
                }
                Step::LeavePrFilesToConversation => {
                    rt.update(|s, tx| {
                        s.prs_ui.tab = PrTab::Conversation;
                        tx.instant();
                    });
                    let (frames, _first, _max, total_ms) = settle_timed(rt, 30);
                    ("leave-pr-files", total_ms, Some(frames))
                }
                Step::OpenStashesBig => {
                    rt.update(|s, tx| {
                        s.route = Route::Stashes;
                        s.stashes_ui.selected = Some(0);
                        tx.instant();
                    });
                    let (_, ms1) = time_frame(rt, 1.0 / 60.0);
                    let (_, ms2) = time_frame(rt, 1.0 / 60.0);
                    ("open-stashes-big", ms1 + ms2, None)
                }
                Step::OpenChanges => {
                    rt.update(|s, tx| {
                        s.route = Route::Changes;
                        tx.instant();
                    });
                    let (frames, _first, _max, total_ms) = settle_timed(rt, 30);
                    ("open-changes", total_ms, Some(frames))
                }
                Step::ToggleDiffMode => {
                    rt.update(|s, _| {
                        s.diff_mode = match s.diff_mode {
                            DiffMode::Unified => DiffMode::Split,
                            DiffMode::Split => DiffMode::Unified,
                        };
                    });
                    let (_, ms) = time_frame(rt, 1.0 / 60.0);
                    ("toggle-diff-mode", ms, None)
                }
                Step::ScrollDown => {
                    rt.wheel(760.0, 480.0, -480.0);
                    let (_, ms) = time_frame(rt, 1.0 / 60.0);
                    ("scroll-down", ms, None)
                }
                Step::ScrollUp => {
                    rt.wheel(760.0, 480.0, 480.0);
                    let (_, ms) = time_frame(rt, 1.0 / 60.0);
                    ("scroll-up", ms, None)
                }
                Step::ToggleCollapseFirstFile => {
                    rt.update(move |s, _| {
                        if !s.history_ui.collapsed.remove(&first_id) {
                            s.history_ui.collapsed.insert(first_id);
                        }
                    });
                    let (_, ms) = time_frame(rt, 1.0 / 60.0);
                    ("toggle-collapse-first", ms, None)
                }
                Step::ToggleProfiler => {
                    rt.update(|s, _| {
                        slice_tear_perf::views::profiler::toggle(s);
                    });
                    let (_, ms) = time_frame(rt, 1.0 / 60.0);
                    ("toggle-profiler", ms, None)
                }
                Step::CycleProfilerTab => {
                    rt.update(|s, _| {
                        s.profiler_ui.tab = match s.profiler_ui.tab {
                            ProfilerTab::Frames => ProfilerTab::Flow,
                            ProfilerTab::Flow => ProfilerTab::HistoryDiff,
                            ProfilerTab::HistoryDiff => ProfilerTab::Hotspots,
                            ProfilerTab::Hotspots => ProfilerTab::Frames,
                        };
                    });
                    let (_, ms) = time_frame(rt, 1.0 / 60.0);
                    ("cycle-profiler-tab", ms, None)
                }
            };
            (op_name, elapsed_ms, settle_frames, rt.elements().len(), rt.state.profiler_ui.open)
        });

        app.profiler_open = next_profiler_open;
        match step {
            Step::OpenHistoryBig => app.surface = Surface::HistoryBig,
            Step::CloseHistory => app.surface = Surface::HistoryList,
            Step::OpenPrFilesBig => app.surface = Surface::PrFilesBig,
            Step::LeavePrFilesToConversation => app.surface = Surface::PrConversation,
            Step::OpenStashesBig => app.surface = Surface::StashesBig,
            Step::OpenChanges => app.surface = Surface::Changes,
            _ => {}
        }

        // Planted fault: simulate a slow unvirtualized frame on ToggleDiffMode in a big diff.
        let reported_ms = if injected_stall
            && matches!(step, Step::ToggleDiffMode)
            && matches!(
                app.surface,
                Surface::HistoryBig | Surface::PrFilesBig | Surface::StashesBig
            ) {
            elapsed_ms + 550.0
        } else {
            elapsed_ms
        };

        // Invariant 1: Every user response stays strictly under 400 ms (scroll under 150 ms).
        let budget = match step {
            Step::ScrollDown | Step::ScrollUp => SCROLL_BUDGET_MS,
            _ => BUDGET_MS,
        };
        ensure(
            "response-under-budget",
            reported_ms < budget,
            format!("{op_name} took {reported_ms:.1} ms (budget {budget:.1} ms)"),
        )?;

        // Invariant 2: Leaving a big diff settles immediately (no multi-second exit animation).
        if let Some(frames) = settle_frames {
            ensure(
                "settle-fast",
                frames <= MAX_CLOSE_SETTLE_FRAMES,
                format!("{op_name} took {frames} frames to settle (max {MAX_CLOSE_SETTLE_FRAMES})"),
            )?;
        }

        // Invariant 3: Mounted element count stays bounded (virtualization holds everywhere).
        ensure(
            "virtualized-element-bound",
            mounted < MAX_MOUNTED_ELEMENTS,
            format!(
                "{op_name} mounted {mounted} elements on {:?} (max {MAX_MOUNTED_ELEMENTS})",
                app.surface
            ),
        )?;

        // Invariant 4: Profiler open state survives route transitions intact.
        ensure(
            "profiler-open-preserved",
            actual_profiler_open == app.profiler_open,
            format!(
                "profiler_ui.open={actual_profiler_open} expected {} after {op_name}",
                app.profiler_open
            ),
        )?;

        Ok(())
    }
}

impl Test for PerfDiffNav {
    type State = ();
    type Action = Step;

    fn info(&self) -> TestInfo {
        TestInfo {
            id: "perf-diff-nav".into(),
            description: Some(
                "Big-diff navigation, scrolling, mode switching, and profiler toggling stay < 400 ms and virtualized"
                    .into(),
            ),
            max_steps: Some(12),
            bug: Some("exceed-budget".into()),
            hosts: vec!["ui".into()],
            services: None,
            concurrency: None,
            allow_pending: None,
            processes: None,
        }
    }

    fn state(&self) {}

    fn hosts(&self) -> Hosts {
        Hosts::new().host("ui", PerfDiffNav)
    }

    fn choices(&self, w: &World<'_, ()>) -> Vec<Choice<Step>> {
        let app = w.app::<NavApp>("ui");
        let mut out = vec![
            Choice::exact(Step::OpenHistoryBig),
            Choice::exact(Step::OpenPrFilesBig),
            Choice::exact(Step::OpenStashesBig),
            Choice::exact(Step::OpenChanges),
            Choice::exact(Step::ToggleDiffMode),
            Choice::exact(Step::ToggleProfiler),
        ];
        if app.profiler_open {
            out.push(Choice::exact(Step::CycleProfilerTab));
        }
        match app.surface {
            Surface::HistoryBig => {
                out.push(Choice::exact(Step::CloseHistory));
                out.push(Choice::exact(Step::ScrollDown));
                out.push(Choice::exact(Step::ScrollUp));
                out.push(Choice::exact(Step::ToggleCollapseFirstFile));
            }
            Surface::PrFilesBig => {
                out.push(Choice::exact(Step::LeavePrFilesToConversation));
                out.push(Choice::exact(Step::ScrollDown));
                out.push(Choice::exact(Step::ScrollUp));
            }
            Surface::StashesBig => {
                out.push(Choice::exact(Step::ScrollDown));
                out.push(Choice::exact(Step::ScrollUp));
            }
            _ => {}
        }
        out
    }

    fn act(&self, w: &mut World<'_, ()>, action: Step) -> Result<(), Failure> {
        w.send("ui", action);
        Ok(())
    }
}

fn main() -> std::io::Result<()> {
    serve_tests(vec![Box::new(PerfDiffNav)])
}
