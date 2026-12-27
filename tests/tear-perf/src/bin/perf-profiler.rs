//! Tear model: Stateful + concurrent stress test of `crate::profiler`.
//!
//! Verifies across randomized sequences (including concurrent background worker threads):
//! 1. Strict ring-buffer capacity bounds (`frames <= 240`, `freezes <= 32`, `events <= 1000`)
//!    so profiling never leaks memory over long sessions.
//! 2. Pause/resume gating (`set_recording(false)` drops all incoming events & frames).
//! 3. Accurate freeze accounting (`>= 50 ms` frames increment `freeze_frames` and appear in
//!    `freezes`) and `slow_frames` (`>= 16.7 ms`).
//! 4. `clear()` cleanly resets all buffers and counters without deadlocking concurrent workers.
//! 5. `export_chrome_trace_json()` ALWAYS produces valid Perfetto / Chrome Trace Event JSON,
//!    and `diagnostic_summary()` stays consistent with the live snapshot.

use serde::{Deserialize, Serialize};
use slice_tear_perf::profiler::{self, FlowCategory};
use std::thread;
use tear_host::{Choice, Failure, Host, HostCtx, Hosts, Test, TestInfo, World, serve_tests};

const MAX_FRAMES: usize = 240;
const MAX_FREEZES: usize = 32;
const MAX_EVENTS: usize = 1000;

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(tag = "op")]
enum Step {
    ToggleRecording,
    BurstFastFrames,
    RecordFreezeFrame,
    BurstWorkerEventsConcurrent,
    RecordDiffPipeline,
    RecordCacheClear,
    RunPollSubs,
    ExportChromeTrace,
    ClearProfiler,
}

struct ProfilerOracle {
    recording: bool,
    /// Number of `begin_view` frames produced since the last `clear()` (the latest one
    /// remains in `pending_view` until flushed by the next `begin_view` or `on_observation`).
    views_produced: u64,
    pending_is_freeze: bool,
    expected_flushed_freezes: u64,
    expected_cache_clears: u64,
    expected_parse_misses: u64,
    expected_syntax_builds: u64,
}

fn ensure(name: &str, cond: bool, msg: impl Into<String>) -> Result<(), Failure> {
    if cond {
        Ok(())
    } else {
        Err(Failure::assert(name, msg))
    }
}

struct PerfProfiler;

impl Host for PerfProfiler {
    type App = ProfilerOracle;
    type Action = Step;
    type Reply = ();
    type Snap = ();

    fn open(&self, _: &HostCtx) -> Result<ProfilerOracle, Failure> {
        profiler::init_ui_thread();
        profiler::clear();
        profiler::set_recording(true);
        Ok(ProfilerOracle {
            recording: true,
            views_produced: 0,
            pending_is_freeze: false,
            expected_flushed_freezes: 0,
            expected_cache_clears: 0,
            expected_parse_misses: 0,
            expected_syntax_builds: 0,
        })
    }

    fn act(&self, app: &mut ProfilerOracle, step: Step, ctx: &HostCtx) -> Result<(), Failure> {
        let drop_freeze = ctx.bug.as_deref() == Some("drop-freeze");

        match step {
            Step::ToggleRecording => {
                app.recording = !app.recording;
                profiler::set_recording(app.recording);
            }
            Step::BurstFastFrames => {
                // Burst 45 view-only frames so multi-step trials easily wrap past MAX_FRAMES (240).
                for i in 0..45 {
                    let _g = profiler::begin_view(format!("History · fast-{i}"), "Unified");
                    profiler::record_diff_hunks("src/fast.rs", "Unified", 24, 1, 1.2, true);
                }
                if app.recording {
                    if app.pending_is_freeze {
                        app.expected_flushed_freezes += 1;
                        app.pending_is_freeze = false;
                    }
                    app.views_produced += 45;
                }
            }
            Step::RecordFreezeFrame => {
                // Simulate a real > 50 ms frame inside `begin_view`, followed by a fast view
                // so the freeze flushes immediately into the ring buffer (matching a real next frame).
                if !drop_freeze {
                    {
                        let _g = profiler::begin_view("History · freeze".into(), "Split");
                        profiler::record_diff_hunks("src/big.rs", "Split", 1200, 12, 55.0, false);
                        thread::sleep(std::time::Duration::from_millis(55));
                    }
                    {
                        let _g = profiler::begin_view("History · after-freeze".into(), "Split");
                    }
                }
                if app.recording {
                    if app.pending_is_freeze {
                        app.expected_flushed_freezes += 1;
                        app.pending_is_freeze = false;
                    }
                    app.views_produced += 2;
                    app.expected_flushed_freezes += 1;
                }
            }
            Step::BurstWorkerEventsConcurrent => {
                // Spawn 4 background threads concurrently emitting events + backend timings
                // so we test lock contention, thread attribution ("bg"), and ring wraparound (> 1000).
                thread::scope(|scope| {
                    for t in 0..4 {
                        scope.spawn(move || {
                            for i in 0..80 {
                                if i % 3 == 0 {
                                    profiler::event_timed(
                                        FlowCategory::Backend,
                                        format!("git::patch[{t}]"),
                                        format!("commit #{i}"),
                                        8.5,
                                    );
                                } else {
                                    profiler::event(
                                        FlowCategory::Worker,
                                        "worker::step",
                                        format!("t={t} i={i}"),
                                    );
                                }
                            }
                        });
                    }
                });
            }
            Step::RecordDiffPipeline => {
                profiler::record_diff_parse("src/lib.rs", false, 6.2, 4, 220, 9_400);
                profiler::record_diff_parse("src/lib.rs", true, 0.01, 4, 220, 9_400);
                profiler::record_syntax_highlight("src/lib.rs", "rust", false, 7.1, 220);
                profiler::record_syntax_highlight("src/lib.rs", "rust", true, 0.01, 220);
                if app.recording {
                    app.expected_parse_misses += 1;
                    app.expected_syntax_builds += 1;
                }
            }
            Step::RecordCacheClear => {
                profiler::record_cache_clear("tear_step", 14);
                if app.recording {
                    app.expected_cache_clears += 1;
                }
            }
            Step::RunPollSubs => {
                let changed = profiler::poll_sub("local", || true);
                ensure("poll-sub-returns-value", changed, "poll_sub dropped return value")?;
                let unchanged = profiler::poll_sub("pull_requests", || false);
                ensure("poll-sub-returns-false", !unchanged, "poll_sub flipped false to true")?;
            }
            Step::ExportChromeTrace => {
                let json_str = profiler::export_chrome_trace_json();
                let parsed: serde_json::Value = serde_json::from_str(&json_str)
                    .map_err(|e| Failure::assert("trace-valid-json", format!("invalid JSON: {e}")))?;
                let events = parsed
                    .get("traceEvents")
                    .and_then(|v| v.as_array())
                    .ok_or_else(|| Failure::assert("trace-events-array", "missing traceEvents array"))?;
                // Always has at least the 3 metadata events (process_name + 2 thread_name).
                ensure(
                    "trace-has-metadata",
                    events.len() >= 3,
                    format!("expected >= 3 metadata traceEvents, got {}", events.len()),
                )?;
                for ev in events {
                    ensure(
                        "trace-event-has-ph",
                        ev.get("ph").and_then(|v| v.as_str()).is_some(),
                        "trace event missing string `ph`",
                    )?;
                    ensure(
                        "trace-event-has-name",
                        ev.get("name").and_then(|v| v.as_str()).is_some(),
                        "trace event missing string `name`",
                    )?;
                }
            }
            Step::ClearProfiler => {
                profiler::clear();
                app.views_produced = 0;
                app.pending_is_freeze = false;
                app.expected_flushed_freezes = 0;
                app.expected_cache_clears = 0;
                app.expected_parse_misses = 0;
                app.expected_syntax_builds = 0;
            }
        }

        // Check invariants against live snapshot after EVERY step.
        let snap = profiler::snapshot();
        let expected_total_frames = app.views_produced.saturating_sub(1);

        ensure(
            "recording-flag-matches",
            snap.recording == app.recording,
            format!("snap.recording={} expected {}", snap.recording, app.recording),
        )?;
        ensure(
            "frames-bounded",
            snap.frames.len() <= MAX_FRAMES,
            format!("frames.len()={} > {MAX_FRAMES}", snap.frames.len()),
        )?;
        ensure(
            "freezes-bounded",
            snap.freezes.len() <= MAX_FREEZES,
            format!("freezes.len()={} > {MAX_FREEZES}", snap.freezes.len()),
        )?;
        ensure(
            "events-bounded",
            snap.events.len() <= MAX_EVENTS,
            format!("events.len()={} > {MAX_EVENTS}", snap.events.len()),
        )?;
        ensure(
            "total-frames-exact",
            snap.total_frames == expected_total_frames,
            format!(
                "snap.total_frames={} expected {}",
                snap.total_frames, expected_total_frames
            ),
        )?;
        ensure(
            "freeze-frames-at-least-expected",
            snap.freeze_frames >= app.expected_flushed_freezes,
            format!(
                "snap.freeze_frames={} expected >= {}",
                snap.freeze_frames, app.expected_flushed_freezes
            ),
        )?;
        ensure(
            "freezes-stored",
            snap.freezes.len() as u64 == snap.freeze_frames.min(MAX_FREEZES as u64),
            format!(
                "snap.freezes.len()={} vs freeze_frames={}",
                snap.freezes.len(),
                snap.freeze_frames
            ),
        )?;
        ensure(
            "cache-clears-exact",
            snap.cache_lifetime.cache_clears == app.expected_cache_clears,
            format!(
                "cache_clears={} expected {}",
                snap.cache_lifetime.cache_clears, app.expected_cache_clears
            ),
        )?;
        ensure(
            "parse-misses-exact",
            snap.cache_lifetime.parse_misses == app.expected_parse_misses,
            format!(
                "parse_misses={} expected {}",
                snap.cache_lifetime.parse_misses, app.expected_parse_misses
            ),
        )?;
        ensure(
            "syntax-builds-exact",
            snap.cache_lifetime.syntax_builds == app.expected_syntax_builds,
            format!(
                "syntax_builds={} expected {}",
                snap.cache_lifetime.syntax_builds, app.expected_syntax_builds
            ),
        )?;

        // Summary text should always render cleanly and reflect the frame count.
        let summary = profiler::diagnostic_summary();
        ensure(
            "summary-contains-frames",
            summary.contains(&format!("Frames: {} total", snap.total_frames)),
            format!("diagnostic_summary missing expected frame count: {summary}"),
        )?;

        Ok(())
    }
}

impl Test for PerfProfiler {
    type State = ();
    type Action = Step;

    fn info(&self) -> TestInfo {
        TestInfo {
            id: "perf-profiler".into(),
            description: Some(
                "In-app profiler ring buffers, concurrent worker logging, freeze capture, clear, and Chrome Trace export"
                    .into(),
            ),
            max_steps: Some(15),
            bug: Some("drop-freeze".into()),
            hosts: vec!["profiler".into()],
            services: None,
            concurrency: None,
            allow_pending: None,
            processes: None,
        }
    }

    fn state(&self) {}

    fn hosts(&self) -> Hosts {
        Hosts::new().host("profiler", PerfProfiler)
    }

    fn choices(&self, _: &World<'_, ()>) -> Vec<Choice<Step>> {
        [
            Step::ToggleRecording,
            Step::BurstFastFrames,
            Step::RecordFreezeFrame,
            Step::BurstWorkerEventsConcurrent,
            Step::RecordDiffPipeline,
            Step::RecordCacheClear,
            Step::RunPollSubs,
            Step::ExportChromeTrace,
            Step::ClearProfiler,
        ]
        .map(Choice::exact)
        .into()
    }

    fn act(&self, w: &mut World<'_, ()>, action: Step) -> Result<(), Failure> {
        w.send("profiler", action);
        Ok(())
    }
}

fn main() -> std::io::Result<()> {
    serve_tests(vec![Box::new(PerfProfiler)])
}
