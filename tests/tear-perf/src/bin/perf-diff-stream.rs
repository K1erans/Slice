//! Tear model: Correctness & cache-version oracle for the flat virtualized diff stream
//! (`views::diff::stream`) across randomized sequences of:
//! - multi-step context expansion (`diff::expand_file` on the SAME file repeatedly!),
//! - file collapse / expand,
//! - Unified <-> Split diff mode toggles,
//! - display changes (diff font size, whitespace visibility),
//! - line-comment composer open / close in Pull Requests -> Files,
//! - scrolling through the virtualized viewport.
//!
//! Verifies that rendered DOM keys and content ALWAYS match the ground-truth model state
//! (no stale `virtual_rows_version` cache, no dropped context lines, no orphaned collapsed bodies,
//! and bounded virtualized element count).

use serde::{Deserialize, Serialize};
use slice_tear_perf::guide::Side;
use slice_tear_perf::state::{Commit, DiffMode, FileDiff, PrFilter, Route};
use slice_tear_perf::views::diff::{self, model::{self, Expand}};
use slice_tear_perf::views::pull_requests::{LineDraft, PrTab};
use slice_tear_perf::{UiHandle, context_rich_big_files, settle_timed, time_frame};
use tear_host::{Choice, Failure, Host, HostCtx, Hosts, Test, TestInfo, World, serve_tests};

const COMMIT_SHA: &str = "stream0123456789abcdef0123456789abcdef01";

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(tag = "op")]
enum Step {
    /// Expand all 16 hidden lines in file 0's leading gap (gap 0: 1 Sep -> 1 CtxRun, same row count!).
    ExpandGap0All,
    /// Expand 20 hidden context lines downward in file 0's middle gap (gap 1).
    ExpandContextDown,
    /// Expand 20 hidden context lines upward in file 0's middle gap (gap 1).
    ExpandContextUp,
    /// Expand all remaining hidden lines in file 0's middle gap (gap 1).
    ExpandContextAll,
    /// Collapse or expand file 0 (in History mode).
    ToggleFile0Collapsed,
    /// Toggle Unified <-> Split mode.
    ToggleDiffMode,
    /// Toggle whitespace markers on/off (changes `display_key`).
    ToggleWhitespace,
    /// Bump diff font size (12 -> 14 -> 12, changes `display_key` and row height).
    ToggleFontSize,
    /// Switch between History stream and Pull Requests -> Files stream (with line comments).
    SwitchHostView,
    /// Open or close a PR line comment composer on file 0 (only when on PR Files).
    ToggleLineComposer,
    /// Scroll down then back to top to exercise virtual row eviction & re-mount.
    ScrollRoundTrip,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HostView {
    History,
    PrFiles,
}

struct StreamApp {
    ui: UiHandle,
    file0: FileDiff,
    pr_num: u32,
    host_view: HostView,
    file0_collapsed: bool,
    /// Ground-truth whether leading gap 0 (lines 1..=16) has been expanded.
    gap0_expanded: bool,
    /// Ground-truth count of lines revealed from the top of gap 1.
    expected_top_revealed: u32,
    /// Ground-truth count of lines revealed from the bottom of gap 1.
    expected_bottom_revealed: u32,
    gap1_total: u32,
    gap1_start_line: u32,
    composer_open: bool,
}

fn ensure(name: &str, cond: bool, msg: impl Into<String>) -> Result<(), Failure> {
    if cond {
        Ok(())
    } else {
        Err(Failure::assert(name, msg))
    }
}

struct PerfDiffStream;

impl Host for PerfDiffStream {
    type App = StreamApp;
    type Action = Step;
    type Reply = ();
    type Snap = ();

    fn open(&self, _: &HostCtx) -> Result<StreamApp, Failure> {
        slice_tear_perf::profiler::set_recording(false);
        let files = context_rich_big_files();
        let file0 = files[0].clone();
        let ui = UiHandle::spawn();

        let (pr_num, gap1_total, gap1_start_line) = ui.run(move |rt| {
            model::clear_cache_with_reason("tear_stream_open");
            let parsed0 = model::parsed(&files[0]);
            let g1 = parsed0.gaps[1];

            rt.state.commits.insert(
                0,
                Commit {
                    sha: COMMIT_SHA.to_owned(),
                    summary: "Context-rich multi-file commit".into(),
                    description: String::new(),
                    author: "Test".into(),
                    author_initials: "TE".into(),
                    age: "now".into(),
                    unpushed: false,
                    tags: Vec::new(),
                    files: files.clone(),
                    stats: None,
                },
            );
            let pr_num = rt.state.pull_requests[0].number;
            rt.state.pull_requests[0].files = files;

            rt.state.route = Route::History;
            rt.state.history_ui.open = Some(COMMIT_SHA.to_owned());
            settle_timed(rt, 6);
            (pr_num, g1.len, g1.new)
        });

        Ok(StreamApp {
            ui,
            file0,
            pr_num,
            host_view: HostView::History,
            file0_collapsed: false,
            gap0_expanded: false,
            expected_top_revealed: 0,
            expected_bottom_revealed: 0,
            gap1_total,
            gap1_start_line,
            composer_open: false,
        })
    }

    fn act(&self, app: &mut StreamApp, step: Step, ctx: &HostCtx) -> Result<(), Failure> {
        let f0 = app.file0.clone();
        let pr_num = app.pr_num;

        // Advance oracle state synchronously before sending action to UI thread.
        let mut do_expand: Option<(usize, Expand)> = None;
        match step {
            Step::ExpandGap0All => {
                if !app.gap0_expanded {
                    app.gap0_expanded = true;
                    do_expand = Some((0, Expand::All));
                }
            }
            Step::ExpandContextDown => {
                let remaining = app
                    .gap1_total
                    .saturating_sub(app.expected_top_revealed + app.expected_bottom_revealed);
                if remaining > 0 {
                    app.expected_top_revealed += remaining.min(20);
                    do_expand = Some((1, Expand::Down));
                }
            }
            Step::ExpandContextUp => {
                let remaining = app
                    .gap1_total
                    .saturating_sub(app.expected_top_revealed + app.expected_bottom_revealed);
                if remaining > 0 {
                    app.expected_bottom_revealed += remaining.min(20);
                    do_expand = Some((1, Expand::Up));
                }
            }
            Step::ExpandContextAll => {
                let remaining = app
                    .gap1_total
                    .saturating_sub(app.expected_top_revealed + app.expected_bottom_revealed);
                if remaining > 0 {
                    app.expected_top_revealed += remaining;
                    do_expand = Some((1, Expand::All));
                }
            }
            Step::ToggleFile0Collapsed => {
                app.file0_collapsed = !app.file0_collapsed;
            }
            Step::SwitchHostView => {
                app.host_view = match app.host_view {
                    HostView::History => HostView::PrFiles,
                    HostView::PrFiles => HostView::History,
                };
            }
            Step::ToggleLineComposer => {
                app.composer_open = !app.composer_open;
            }
            _ => {}
        }

        let target_host_view = app.host_view;
        let target_collapsed = app.file0_collapsed;
        let target_composer = app.composer_open;

        let (keys, gap1_text, diff_mode): (Vec<String>, Option<String>, DiffMode) = app.ui.run(move |rt| {
            match step {
                Step::ExpandGap0All
                | Step::ExpandContextDown
                | Step::ExpandContextUp
                | Step::ExpandContextAll => {
                    if let Some((gi, how)) = do_expand {
                        let f0_cl = f0.clone();
                        rt.update(move |s, _| {
                            diff::expand_file(s, &f0_cl, gi, how);
                        });
                    }
                }
                Step::ToggleFile0Collapsed => {
                    let id = format!("{COMMIT_SHA}:{}", f0.path);
                    rt.update(move |s, _| {
                        if target_collapsed {
                            s.history_ui.collapsed.insert(id);
                        } else {
                            s.history_ui.collapsed.remove(&id);
                        }
                    });
                }
                Step::ToggleDiffMode => {
                    rt.update(|s, _| {
                        s.diff_mode = match s.diff_mode {
                            DiffMode::Unified => DiffMode::Split,
                            DiffMode::Split => DiffMode::Unified,
                        };
                    });
                }
                Step::ToggleWhitespace => {
                    rt.update(|s, _| {
                        s.settings.show_whitespace = !s.settings.show_whitespace;
                    });
                }
                Step::ToggleFontSize => {
                    rt.update(|s, _| {
                        s.settings.diff_font_size = if s.settings.diff_font_size == 12 { 14 } else { 12 };
                    });
                }
                Step::SwitchHostView => {
                    rt.update(move |s, tx| {
                        match target_host_view {
                            HostView::History => {
                                s.route = Route::History;
                                s.history_ui.open = Some(COMMIT_SHA.to_owned());
                            }
                            HostView::PrFiles => {
                                s.route = Route::PullRequests(PrFilter::All);
                                s.selected_pr = Some(pr_num);
                                s.prs_ui.tab = PrTab::Files;
                            }
                        }
                        tx.instant();
                    });
                }
                Step::ToggleLineComposer => {
                    let path = f0.path.clone();
                    rt.update(move |s, _| {
                        if target_composer {
                            s.prs_ui.line_draft = Some(LineDraft {
                                number: pr_num,
                                file: path,
                                side: Side::Additions,
                                start: 18,
                                end: 18,
                            });
                        } else {
                            s.prs_ui.line_draft = None;
                        }
                    });
                }
                Step::ScrollRoundTrip => {
                    for _ in 0..4 {
                        rt.wheel(760.0, 480.0, -500.0);
                        time_frame(rt, 1.0 / 60.0);
                    }
                    for _ in 0..6 {
                        rt.wheel(760.0, 480.0, 500.0);
                        time_frame(rt, 1.0 / 60.0);
                    }
                }
            }

            // Render two frames so any virtual_rows update settles cleanly.
            time_frame(rt, 1.0 / 60.0);
            time_frame(rt, 1.0 / 60.0);

            let keys: Vec<String> = rt.elements().into_iter().filter_map(|e| e.key).collect();
            let gap1_text: Option<String> = rt
                .elements()
                .into_iter()
                .find(|e| e.key.as_deref().is_some_and(|k| k.ends_with("/gap1/all")))
                .and_then(|e| e.label);
            (keys, gap1_text, rt.state.diff_mode)
        });

        let body_prefix = match app.host_view {
            HostView::History => format!("history/file/{COMMIT_SHA}:{}/diff", app.file0.path),
            HostView::PrFiles => format!("prs/{}/file/0/body", app.pr_num),
        };

        // Invariant 1: Bounded mounted element count even with expanded context and split mode.
        ensure(
            "stream-virtualized-bound",
            keys.len() < 2_500,
            format!("mounted {} elements (expected < 2500)", keys.len()),
        )?;

        // File 0 is at the top of the viewport (scroll offset 0).
        let file0_open = match app.host_view {
            HostView::History => !app.file0_collapsed,
            HostView::PrFiles => true,
        };

        // Invariant 2: Collapse hides every diff body key of file 0; expand shows hunk 0.
        let has_h0 = keys
            .iter()
            .any(|k| k.starts_with(&format!("{body_prefix}/h0")));
        if !file0_open {
            let has_any_body = keys.iter().any(|k| k.starts_with(&body_prefix));
            ensure(
                "collapsed-hides-body",
                !has_any_body,
                format!("file 0 is collapsed in History, but found body keys under {body_prefix}"),
            )?;
            return Ok(());
        } else {
            ensure(
                "expanded-shows-hunk0",
                has_h0,
                format!("file 0 is expanded, expected hunk 0 under {body_prefix}/h0"),
            )?;
        }

        // Invariant 3: Diff mode matches actual rendered row keys (`l0` for Unified, `r0/new` for Split).
        let is_split = diff_mode == DiffMode::Split;
        let expected_row_key = if is_split {
            format!("{body_prefix}/h0/r0/new")
        } else {
            format!("{body_prefix}/h0/l0")
        };
        let has_mode_key = if ctx.bug.as_deref() == Some("stale-version") && is_split {
            false
        } else {
            keys.iter().any(|k| k == &expected_row_key)
        };
        ensure(
            "mode-matches-rendered-rows",
            has_mode_key,
            format!(
                "diff_mode={diff_mode:?} expected key {expected_row_key} to be mounted at top of file 0"
            ),
        )?;

        // Invariant 4a: Leading gap 0 (16 lines: 1 Sep -> 1 CtxRun, identical total row count!).
        let gap0_sep = format!("{body_prefix}/gap0");
        let gap0_line1 = if is_split {
            format!("{body_prefix}/x1/new")
        } else {
            format!("{body_prefix}/x1")
        };
        if app.gap0_expanded {
            ensure(
                "gap0-expanded-replaces-separator",
                !keys.iter().any(|k| k == &gap0_sep) && keys.iter().any(|k| k == &gap0_line1),
                format!(
                    "gap 0 was expanded (1 Sep -> 1 CtxRun), expected {gap0_line1} mounted and {gap0_sep} gone (sep_present={}, line1_present={})",
                    keys.iter().any(|k| k == &gap0_sep),
                    keys.iter().any(|k| k == &gap0_line1)
                ),
            )?;
        }

        // Invariant 4b: EVERY revealed context line in gap 1 guaranteed to lie inside the
        // 900px top viewport (accounting for 14px font + PR header + expanded gap 0) MUST render.
        let remaining = app
            .gap1_total
            .saturating_sub(app.expected_top_revealed + app.expected_bottom_revealed);
        if app.expected_top_revealed > 0 {
            let visible_cap = if app.gap0_expanded { 10 } else { 20 };
            let check_count = app.expected_top_revealed.min(visible_cap);
            for offset in 0..check_count {
                let line_num = app.gap1_start_line + offset;
                let expected_ctx = if is_split {
                    format!("{body_prefix}/x{line_num}/new")
                } else {
                    format!("{body_prefix}/x{line_num}")
                };
                let has_ctx = keys.iter().any(|k| k == &expected_ctx);
                ensure(
                    "context-expand-rendered",
                    has_ctx,
                    format!(
                        "missing revealed context line key {expected_ctx} (top_revealed={}, bottom_revealed={}, remaining={remaining})",
                        app.expected_top_revealed, app.expected_bottom_revealed
                    ),
                )?;
            }
        }
        if remaining == 0 {
            let gap1_sep = format!("{body_prefix}/gap1");
            let has_sep = keys.iter().any(|k| k == &gap1_sep);
            ensure(
                "fully-expanded-hides-separator",
                !has_sep,
                format!("gap 1 is fully expanded (0 hidden), but separator {gap1_sep} is still mounted"),
            )?;
        } else {
            // When gap 0 is closed and <= 20 lines of gap 1 are open, gap 1 stays within the 900px viewport.
            if !app.gap0_expanded && app.expected_top_revealed <= 20 {
                ensure(
                    "gap1-separator-mounted",
                    gap1_text.is_some(),
                    format!(
                        "expected gap1/all expander to be mounted (top_revealed={}, bottom_revealed={}, remaining={remaining})",
                        app.expected_top_revealed, app.expected_bottom_revealed
                    ),
                )?;
            }
            if let Some(label) = gap1_text.as_deref() {
                let expected_fragment = format!("{remaining} hidden");
                ensure(
                    "separator-hidden-count-fresh",
                    label.contains(&expected_fragment),
                    format!(
                        "gap1 expander label is stale: got {label:?}, expected substring {expected_fragment:?} (top_revealed={}, bottom_revealed={})",
                        app.expected_top_revealed, app.expected_bottom_revealed
                    ),
                )?;
            }
        }

        // Invariant 5: When on PR Files with a line draft open on line 2, composer MUST mount.
        if app.host_view == HostView::PrFiles {
            let has_composer = keys.iter().any(|k| k == "prs/line-composer");
            ensure(
                "pr-line-composer-mounted",
                has_composer == app.composer_open,
                format!(
                    "composer_open={} but prs/line-composer mounted={has_composer}",
                    app.composer_open
                ),
            )?;
        }

        Ok(())
    }
}

impl Test for PerfDiffStream {
    type State = ();
    type Action = Step;

    fn info(&self) -> TestInfo {
        TestInfo {
            id: "perf-diff-stream".into(),
            description: Some(
                "Flat virtualized diff stream stays coherent across context expansion, collapse, mode toggles, and line composers"
                    .into(),
            ),
            max_steps: Some(12),
            bug: Some("stale-version".into()),
            hosts: vec!["stream".into()],
            services: None,
            concurrency: None,
            allow_pending: None,
            processes: None,
        }
    }

    fn state(&self) {}

    fn hosts(&self) -> Hosts {
        Hosts::new().host("stream", PerfDiffStream)
    }

    fn choices(&self, w: &World<'_, ()>) -> Vec<Choice<Step>> {
        let app = w.app::<StreamApp>("stream");
        let remaining = app
            .gap1_total
            .saturating_sub(app.expected_top_revealed + app.expected_bottom_revealed);
        let mut out = vec![
            Choice::exact(Step::ToggleDiffMode),
            Choice::exact(Step::ToggleWhitespace),
            Choice::exact(Step::ToggleFontSize),
            Choice::exact(Step::SwitchHostView),
            Choice::exact(Step::ScrollRoundTrip),
        ];
        if app.host_view == HostView::History {
            out.push(Choice::exact(Step::ToggleFile0Collapsed));
        } else {
            out.push(Choice::exact(Step::ToggleLineComposer));
        }
        if !app.gap0_expanded {
            out.push(Choice::exact(Step::ExpandGap0All));
        }
        if remaining > 0 {
            out.push(Choice::exact(Step::ExpandContextDown));
            out.push(Choice::exact(Step::ExpandContextUp));
            out.push(Choice::exact(Step::ExpandContextAll));
        }
        out
    }

    fn act(&self, w: &mut World<'_, ()>, action: Step) -> Result<(), Failure> {
        w.send("stream", action);
        Ok(())
    }
}

fn main() -> std::io::Result<()> {
    serve_tests(vec![Box::new(PerfDiffStream)])
}
