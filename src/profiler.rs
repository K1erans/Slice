//! Custom in-app debugger and profiler for Slice.
//!
//! Combines two telemetry layers into one bounded, thread-safe store:
//! 1. **Rune frame observability** (`App::on_frame_observation_when`): exact CPU wall-clock
//!    stage timings (`Redraw`, `Runtime`, `View`, `Commit`, `Layout`, `Text`, `Paint`,
//!    `GlyphAtlas`, `Apply`, `Upload`, `Encode`, `Submit`, `Present`, `SystemFontFallback`)
//!    and per-frame memo / paint-keep cache counts.
//! 2. **Slice data-flow instrumentation**: navigation, user actions, `state::poll` subsystem
//!    activity, background worker & Git/GitHub backend calls (latency + payload sizes),
//!    diff parsing / syntax highlighting / cache clears, and per-file diff build times.
//!
//! Overhead stays tiny: when paused, every hook checks one relaxed atomic boolean.

use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
use std::path::PathBuf;
#[cfg(not(test))]
use std::sync::atomic::AtomicBool;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::LazyLock;
#[cfg(not(test))]
use std::sync::Mutex;
use std::thread::ThreadId;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use rune::{FrameEncoded, FrameGate, FrameObservation, FrameOutcome, FrameStage, StageBoundary};

/// Frame duration (ms) above which a frame is flagged as slow (missed 60 Hz budget).
pub const SLOW_MS: f64 = 16.7;
/// Frame duration (ms) above which a frame is captured as a UI freeze snapshot.
pub const FREEZE_MS: f64 = 50.0;

const MAX_FRAMES: usize = 240;
const MAX_FREEZES: usize = 32;
const MAX_EVENTS: usize = 1000;
const MAX_TOP_FILES: usize = 8;

static START: LazyLock<Instant> = LazyLock::new(Instant::now);
static UI_THREAD: LazyLock<ThreadId> = LazyLock::new(|| std::thread::current().id());
#[cfg(not(test))]
static RECORDING: AtomicBool = AtomicBool::new(true);
static NEXT_EVENT_ID: AtomicU64 = AtomicU64::new(1);
static SYNTHETIC_SEQ: AtomicU64 = AtomicU64::new(1_000_000);
static FRAME_GATE: LazyLock<FrameGate> = LazyLock::new(|| FrameGate::new(!cfg!(test)));
#[cfg(not(test))]
static CORE: LazyLock<Mutex<Core>> = LazyLock::new(|| Mutex::new(Core::default()));

#[cfg(test)]
thread_local! {
    /// Per-test-thread isolation so parallel tests never interfere via global profiler state.
    static TEST_RECORDING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static TEST_CORE: RefCell<Core> = RefCell::new(Core::default());
}

#[cfg(not(test))]
#[inline]
fn with_core<R>(f: impl FnOnce(&mut Core) -> R) -> R {
    let mut core = CORE.lock().unwrap();
    f(&mut core)
}

#[cfg(test)]
#[inline]
fn with_core<R>(f: impl FnOnce(&mut Core) -> R) -> R {
    TEST_CORE.with(|cell| f(&mut cell.borrow_mut()))
}

/// Call once on the UI thread at startup so thread attribution (`ui` vs `bg`) is exact.
pub fn init_ui_thread() {
    let _ = *START;
    let _ = *UI_THREAD;
}

/// Gate passed to `rune::App::on_frame_observation_when`.
pub fn frame_gate() -> FrameGate {
    FRAME_GATE.clone()
}

#[inline]
pub fn is_recording() -> bool {
    #[cfg(test)]
    {
        TEST_RECORDING.with(|c| c.get())
    }
    #[cfg(not(test))]
    {
        RECORDING.load(Ordering::Relaxed)
    }
}

pub fn set_recording(enabled: bool) {
    #[cfg(test)]
    {
        TEST_RECORDING.with(|c| c.set(enabled));
    }
    #[cfg(not(test))]
    {
        RECORDING.store(enabled, Ordering::Relaxed);
        FRAME_GATE.set_enabled(enabled);
    }
}

pub fn toggle_recording() -> bool {
    let next = !is_recording();
    set_recording(next);
    next
}

/// Milliseconds elapsed since process start.
#[inline]
pub fn elapsed_ms() -> f64 {
    START.elapsed().as_secs_f64() * 1000.0
}

fn current_thread_label() -> &'static str {
    if std::thread::current().id() == *UI_THREAD { "ui" } else { "bg" }
}

// ---------------------------------------------------------------------------
// Public snapshot & data types

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    Info,
    Warn,
    Freeze,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlowCategory {
    Nav,
    Action,
    Worker,
    Backend,
    Cache,
    Diff,
    Poll,
    Frame,
}

impl FlowCategory {
    pub fn label(self) -> &'static str {
        match self {
            Self::Nav => "Nav",
            Self::Action => "Action",
            Self::Worker => "Worker",
            Self::Backend => "Backend",
            Self::Cache => "Cache",
            Self::Diff => "Diff",
            Self::Poll => "Poll",
            Self::Frame => "Frame",
        }
    }
}

#[derive(Clone, Debug)]
pub struct FlowEvent {
    pub id: u64,
    pub t_ms: f64,
    pub thread: &'static str,
    pub category: FlowCategory,
    pub name: String,
    pub detail: String,
    pub duration_ms: Option<f64>,
    pub severity: Severity,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutcomeKind {
    Drawn,
    Unchanged,
    Skipped,
    ViewOnly,
}

impl OutcomeKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Drawn => "Drawn",
            Self::Unchanged => "Unchanged",
            Self::Skipped => "Skipped",
            Self::ViewOnly => "View",
        }
    }
}

/// CPU wall-clock timings (ms) across Rune's frame stages for one frame.
#[derive(Clone, Copy, Debug, Default)]
pub struct RuneStages {
    pub redraw_ms: f64,
    pub acquire_ms: f64,
    pub runtime_ms: f64,
    pub view_ms: f64,
    pub commit_ms: f64,
    pub layout_ms: f64,
    pub text_ms: f64,
    pub glyph_atlas_ms: f64,
    pub paint_ms: f64,
    pub apply_ms: f64,
    pub upload_ms: f64,
    pub encode_ms: f64,
    pub submit_ms: f64,
    pub present_ms: f64,
    pub font_fallback_ms: f64,
    pub text_warm_ms: f64,
}

impl RuneStages {
    pub fn rows(&self) -> [(&'static str, f64); 12] {
        [
            ("View (app::view)", self.view_ms),
            ("Commit (reconcile)", self.commit_ms),
            ("Layout (Taffy)", self.layout_ms),
            ("Text (Parley)", self.text_ms),
            ("Paint (instances)", self.paint_ms),
            ("GlyphAtlas", self.glyph_atlas_ms),
            ("Apply (motion/scroll)", self.apply_ms),
            ("Upload (GPU)", self.upload_ms),
            ("Encode (GPU)", self.encode_ms),
            ("Submit (GPU)", self.submit_ms),
            ("Present", self.present_ms),
            ("FontFallback", self.font_fallback_ms),
        ]
    }

    pub fn dominant_summary(&self) -> String {
        let mut parts: Vec<(&'static str, f64)> = [
            ("View", self.view_ms),
            ("Text", self.text_ms),
            ("Layout", (self.layout_ms - self.text_ms).max(0.0)),
            ("Commit-excl", (self.commit_ms - self.view_ms - self.layout_ms).max(0.0)),
            ("Paint", self.paint_ms),
            ("Glyph", self.glyph_atlas_ms),
            ("Encode", self.encode_ms),
            ("Present", self.present_ms),
        ]
        .into_iter()
        .filter(|(_, ms)| *ms >= 0.5)
        .collect();
        parts.sort_by(|a, b| b.1.total_cmp(&a.1));
        parts.truncate(3);
        if parts.is_empty() {
            return String::new();
        }
        parts
            .into_iter()
            .map(|(n, ms)| format!("{n} {ms:.1}ms"))
            .collect::<Vec<_>>()
            .join(" · ")
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct CacheCounts {
    pub memo_hits: u32,
    pub memo_misses: u32,
    pub paint_hits: u32,
    pub paint_misses: u32,
}

#[derive(Clone, Debug)]
pub struct SpanTiming {
    pub name: &'static str,
    pub calls: u32,
    pub total_ms: f64,
    pub max_ms: f64,
}

#[derive(Clone, Debug)]
pub struct DiffFileSample {
    pub path: String,
    pub mode: &'static str,
    pub lines: usize,
    pub hunks: usize,
    pub render_ms: f64,
    pub parse_ms: f64,
    pub syntax_ms: f64,
    pub parse_hit: bool,
    pub syntax_hit: bool,
    pub memoized: bool,
}

/// One observed wall-clock interval (microseconds since process start) for Perfetto/Chrome Trace.
#[derive(Clone, Copy, Debug)]
pub struct TraceInterval {
    pub name: &'static str,
    pub start_us: u64,
    pub dur_us: u64,
}

#[derive(Clone, Debug, Default)]
pub struct ViewReport {
    pub route: String,
    pub diff_mode: &'static str,
    pub app_view_ms: f64,
    pub profiler_ui_ms: f64,
    pub spans: Vec<SpanTiming>,
    pub span_intervals: Vec<TraceInterval>,
    pub diff_files_rendered: usize,
    pub diff_files_unmemoized: usize,
    pub diff_lines_rendered: usize,
    pub diff_parse_hits: usize,
    pub diff_parse_misses: usize,
    pub diff_parse_ms: f64,
    pub syntax_hits: usize,
    pub syntax_builds: usize,
    pub syntax_ms: f64,
    pub history_visible_calls: usize,
    pub history_rows_built: usize,
    pub top_files: Vec<DiffFileSample>,
}

#[derive(Clone, Debug)]
pub struct FrameSample {
    pub seq: u64,
    pub t_ms: f64,
    pub outcome: OutcomeKind,
    pub total_ms: f64,
    pub update_ms: Option<f64>,
    pub encode_ms: Option<f64>,
    pub input_to_frame_ms: Option<f64>,
    pub stages: RuneStages,
    pub stage_intervals: Vec<TraceInterval>,
    pub cache: Option<CacheCounts>,
    pub view: Option<ViewReport>,
    pub severity: Severity,
}

#[derive(Clone, Debug, Default)]
pub struct AggregateStat {
    pub count: u64,
    pub changed: u64,
    pub total_ms: f64,
    pub max_ms: f64,
    pub last_detail: String,
}

#[derive(Clone, Debug, Default)]
pub struct CacheLifetime {
    pub parse_hits: u64,
    pub parse_misses: u64,
    pub parse_total_ms: f64,
    pub parse_max_ms: f64,
    pub syntax_hits: u64,
    pub syntax_builds: u64,
    pub syntax_total_ms: f64,
    pub syntax_max_ms: f64,
    pub cache_clears: u64,
    pub cache_evicted_total: u64,
    pub last_clear_reason: String,
}

#[derive(Clone, Debug)]
pub struct Snapshot {
    pub recording: bool,
    pub total_frames: u64,
    pub slow_frames: u64,
    pub freeze_frames: u64,
    pub frames: Vec<FrameSample>,
    pub freezes: Vec<FrameSample>,
    pub events: Vec<FlowEvent>,
    pub stage_totals: BTreeMap<&'static str, AggregateStat>,
    pub backend_stats: BTreeMap<String, AggregateStat>,
    pub poll_stats: BTreeMap<&'static str, AggregateStat>,
    pub cache_lifetime: CacheLifetime,
    pub file_last_render: BTreeMap<String, DiffFileSample>,
}

// ---------------------------------------------------------------------------
// Internal core state

#[derive(Default)]
struct InProgressFrame {
    seq: Option<u64>,
    open_stages: Vec<(FrameStage, Instant)>,
    stages: RuneStages,
    stage_intervals: Vec<TraceInterval>,
}

#[derive(Default)]
struct Core {
    total_frames: u64,
    slow_frames: u64,
    freeze_frames: u64,
    frames: VecDeque<FrameSample>,
    freezes: VecDeque<FrameSample>,
    events: VecDeque<FlowEvent>,
    in_progress: InProgressFrame,
    pending_view: Option<ViewReport>,
    stage_totals: BTreeMap<&'static str, AggregateStat>,
    backend_stats: BTreeMap<String, AggregateStat>,
    poll_stats: BTreeMap<&'static str, AggregateStat>,
    cache_lifetime: CacheLifetime,
    file_last_render: BTreeMap<String, DiffFileSample>,
}

impl Core {
    fn push_event(&mut self, ev: FlowEvent) {
        if self.events.len() >= MAX_EVENTS {
            self.events.pop_front();
        }
        self.events.push_back(ev);
    }

    fn record_stage_agg(&mut self, name: &'static str, ms: f64) {
        if ms <= 0.0 {
            return;
        }
        let e = self.stage_totals.entry(name).or_default();
        e.count += 1;
        e.total_ms += ms;
        if ms > e.max_ms {
            e.max_ms = ms;
        }
    }

    fn finish_frame(&mut self, mut sample: FrameSample) {
        self.total_frames += 1;
        if sample.severity == Severity::Warn || sample.severity == Severity::Freeze {
            self.slow_frames += 1;
        }
        if sample.severity == Severity::Freeze {
            self.freeze_frames += 1;
            if self.freezes.len() >= MAX_FREEZES {
                self.freezes.pop_front();
            }
            self.freezes.push_back(sample.clone());

            let route = sample.view.as_ref().map_or("—", |v| v.route.as_str());
            let dom = sample.stages.dominant_summary();
            let diff_info = sample
                .view
                .as_ref()
                .filter(|v| v.diff_files_rendered > 0)
                .map(|v| {
                    format!(
                        " · {} files / {} lines{}",
                        v.diff_files_rendered,
                        v.diff_lines_rendered,
                        if v.diff_files_unmemoized > 0 {
                            format!(" ({} unmemoized)", v.diff_files_unmemoized)
                        } else {
                            String::new()
                        }
                    )
                })
                .unwrap_or_default();
            let detail = if dom.is_empty() {
                format!("{route}{diff_info}")
            } else {
                format!("{route} · [{dom}]{diff_info}")
            };
            self.push_event(FlowEvent {
                id: NEXT_EVENT_ID.fetch_add(1, Ordering::Relaxed),
                t_ms: sample.t_ms,
                thread: "ui",
                category: FlowCategory::Frame,
                name: format!("Frame #{} FREEZE", sample.seq),
                detail,
                duration_ms: Some(sample.total_ms),
                severity: Severity::Freeze,
            });
        }

        // Keep cumulative stage totals.
        for (name, ms) in sample.stages.rows() {
            self.record_stage_agg(name, ms);
        }
        if let Some(view) = &sample.view {
            for f in &view.top_files {
                self.file_last_render.insert(f.path.clone(), f.clone());
            }
            // Keep bounded to the 128 most recent/heaviest files.
            while self.file_last_render.len() > 128 {
                if let Some(k) = self.file_last_render.keys().next().cloned() {
                    self.file_last_render.remove(&k);
                }
            }
            if sample.stages.view_ms == 0.0 && view.app_view_ms > 0.0 {
                sample.stages.view_ms = view.app_view_ms;
                self.record_stage_agg("View (app::view)", view.app_view_ms);
            }
        }

        if self.frames.len() >= MAX_FRAMES {
            self.frames.pop_front();
        }
        self.frames.push_back(sample);
    }
}

fn classify(ms: f64) -> Severity {
    if ms >= FREEZE_MS {
        Severity::Freeze
    } else if ms >= SLOW_MS {
        Severity::Warn
    } else {
        Severity::Info
    }
}

// ---------------------------------------------------------------------------
// Rune observability hook

/// Wired into `rune::App::on_frame_observation_when`.
pub fn on_observation(obs: FrameObservation<'_>) {
    if !is_recording() {
        return;
    }
    match obs {
        FrameObservation::Stage(ev) => {
            with_core(|core| {
                let seq = ev.seq();
                if seq.is_some()
                    && core.in_progress.seq != seq
                    && ev.stage() == FrameStage::Redraw
                    && ev.boundary() == StageBoundary::Begin
                {
                    core.in_progress = InProgressFrame { seq, ..Default::default() };
                }
                match ev.boundary() {
                    StageBoundary::Begin => {
                        core.in_progress.open_stages.push((ev.stage(), ev.at()));
                    }
                    StageBoundary::End => {
                        let pos = core
                            .in_progress
                            .open_stages
                            .iter()
                            .rposition(|(st, _)| *st == ev.stage());
                        let Some(pos) = pos else { return };
                        let (_, start) = core.in_progress.open_stages.remove(pos);
                        let dur = ev.at().saturating_duration_since(start);
                        let ms = dur.as_secs_f64() * 1000.0;
                        if seq.is_none() {
                            // Out-of-frame work (startup text warm, font fallback, etc.).
                            if ms >= 2.0 {
                                let sev = classify(ms);
                                core.push_event(FlowEvent {
                                    id: NEXT_EVENT_ID.fetch_add(1, Ordering::Relaxed),
                                    t_ms: elapsed_ms(),
                                    thread: "ui",
                                    category: FlowCategory::Frame,
                                    name: format!("Out-of-frame {:?}", ev.stage()),
                                    detail: "CPU work outside redraw".into(),
                                    duration_ms: Some(ms),
                                    severity: sev,
                                });
                            }
                            return;
                        }
                        add_stage(&mut core.in_progress.stages, ev.stage(), ms);
                        if let Some(name) = stage_trace_name(ev.stage()) {
                            let start_us = start.saturating_duration_since(*START).as_micros() as u64;
                            let dur_us = dur.as_micros() as u64;
                            if dur_us > 0 && core.in_progress.stage_intervals.len() < 64 {
                                core.in_progress.stage_intervals.push(TraceInterval { name, start_us, dur_us });
                            }
                        }
                    }
                }
            });
        }
        FrameObservation::Encoded(enc) => {
            record_encoded(enc);
        }
        FrameObservation::Interrupted => {
            with_core(|core| {
                core.in_progress = InProgressFrame::default();
            });
        }
        _ => {}
    }
}

fn stage_trace_name(stage: FrameStage) -> Option<&'static str> {
    match stage {
        FrameStage::View => Some("View (app::view)"),
        FrameStage::Commit => Some("Commit (reconcile)"),
        FrameStage::Layout => Some("Layout (Taffy)"),
        FrameStage::Text => Some("Text (Parley)"),
        FrameStage::Paint => Some("Paint (instances)"),
        FrameStage::GlyphAtlas => Some("GlyphAtlas"),
        FrameStage::Apply => Some("Apply (motion/scroll)"),
        FrameStage::Upload => Some("Upload (GPU)"),
        FrameStage::Encode => Some("Encode (GPU)"),
        FrameStage::Submit => Some("Submit (GPU)"),
        FrameStage::Present => Some("Present"),
        FrameStage::SystemFontFallback => Some("FontFallback"),
        _ => None,
    }
}

fn add_stage(s: &mut RuneStages, stage: FrameStage, ms: f64) {
    match stage {
        FrameStage::Redraw => s.redraw_ms += ms,
        FrameStage::Acquire => s.acquire_ms += ms,
        FrameStage::Runtime => s.runtime_ms += ms,
        FrameStage::View => s.view_ms += ms,
        FrameStage::Commit => s.commit_ms += ms,
        FrameStage::Layout => s.layout_ms += ms,
        FrameStage::Text => s.text_ms += ms,
        FrameStage::GlyphAtlas => s.glyph_atlas_ms += ms,
        FrameStage::Paint => s.paint_ms += ms,
        FrameStage::Apply => s.apply_ms += ms,
        FrameStage::Upload => s.upload_ms += ms,
        FrameStage::Encode => s.encode_ms += ms,
        FrameStage::Submit => s.submit_ms += ms,
        FrameStage::Present => s.present_ms += ms,
        FrameStage::SystemFontFallback => s.font_fallback_ms += ms,
        FrameStage::TextWarm => s.text_warm_ms += ms,
        _ => {}
    }
}

fn record_encoded(enc: &FrameEncoded) {
    with_core(|core| {
        let in_prog = std::mem::take(&mut core.in_progress);
        let stages = in_prog.stages;
        let stage_intervals = in_prog.stage_intervals;
        let view = core.pending_view.take();
        let outcome = match enc.outcome() {
            FrameOutcome::Drawn => OutcomeKind::Drawn,
            FrameOutcome::Unchanged => OutcomeKind::Unchanged,
            FrameOutcome::Skipped => OutcomeKind::Skipped,
            _ => OutcomeKind::Drawn,
        };
        let update_ms = enc.update_ms();
        let encode_ms = enc.encode_ms();
        let total_ms = if stages.redraw_ms > 0.0 {
            stages.redraw_ms
        } else {
            update_ms.unwrap_or(0.0) + encode_ms.unwrap_or(0.0)
        };
        // Skip silent Unchanged frames that did < 0.5ms and had no view rebuild, so idle
        // wake timers don't drown out real frames in the 240-frame ring buffer.
        if outcome == OutcomeKind::Unchanged && view.is_none() && total_ms < 0.5 {
            return;
        }
        let cache = enc.cache_counts().map(|c| CacheCounts {
            memo_hits: c.memo_hits,
            memo_misses: c.memo_misses,
            paint_hits: c.paint_hits,
            paint_misses: c.paint_misses,
        });
        let severity = classify(total_ms);
        let sample = FrameSample {
            seq: enc.seq(),
            t_ms: elapsed_ms(),
            outcome,
            total_ms,
            update_ms,
            encode_ms,
            input_to_frame_ms: enc.input_to_frame().map(|d| d.as_secs_f64() * 1000.0),
            stages,
            stage_intervals,
            cache,
            view,
            severity,
        };
        core.finish_frame(sample);
    });
}

// ---------------------------------------------------------------------------
// Thread-local per-view frame collector (zero mutex locks during app::view)

struct ActiveView {
    route: String,
    diff_mode: &'static str,
    started: Instant,
    profiler_ui_ms: f64,
    spans: Vec<SpanTiming>,
    span_intervals: Vec<TraceInterval>,
    diff_files_rendered: usize,
    diff_files_unmemoized: usize,
    diff_lines_rendered: usize,
    diff_parse_hits: usize,
    diff_parse_misses: usize,
    diff_parse_ms: f64,
    syntax_hits: usize,
    syntax_builds: usize,
    syntax_ms: f64,
    history_visible_calls: usize,
    history_rows_built: usize,
    /// Per-file parse/syntax timings observed during this frame, merged into `top_files` when `hunks` finishes.
    file_parse: BTreeMap<String, (f64, bool)>,
    file_syntax: BTreeMap<String, (f64, bool)>,
    top_files: Vec<DiffFileSample>,
}

impl ActiveView {
    fn add_span(&mut self, name: &'static str, ms: f64) {
        add_span_to(&mut self.spans, name, ms);
    }

    fn add_span_interval(&mut self, name: &'static str, start: Instant, dur: std::time::Duration) {
        let dur_us = dur.as_micros() as u64;
        if dur_us > 0 && self.span_intervals.len() < 128 {
            let start_us = start.saturating_duration_since(*START).as_micros() as u64;
            self.span_intervals.push(TraceInterval { name, start_us, dur_us });
        }
    }
}

fn add_span_to(spans: &mut Vec<SpanTiming>, name: &'static str, ms: f64) {
    if let Some(existing) = spans.iter_mut().find(|s| s.name == name) {
        existing.calls += 1;
        existing.total_ms += ms;
        if ms > existing.max_ms {
            existing.max_ms = ms;
        }
    } else {
        spans.push(SpanTiming {
            name,
            calls: 1,
            total_ms: ms,
            max_ms: ms,
        });
    }
}

/// Merge a file's hunk/chunk build sample into `top_files` and per-frame counts.
/// Multiple visible virtualized chunks of the same file aggregate into one file entry.
#[allow(clippy::too_many_arguments)]
fn merge_diff_file(
    top_files: &mut Vec<DiffFileSample>,
    diff_files_rendered: &mut usize,
    diff_files_unmemoized: &mut usize,
    diff_lines_rendered: &mut usize,
    path: &str,
    mode: &'static str,
    lines: usize,
    hunks: usize,
    ms: f64,
    parse_ms: f64,
    parse_hit: bool,
    syntax_ms: f64,
    syntax_hit: bool,
    memoized: bool,
) {
    *diff_lines_rendered += lines;
    if let Some(existing) = top_files.iter_mut().find(|f| f.path == path) {
        existing.lines += lines;
        existing.hunks = existing.hunks.max(hunks);
        existing.render_ms += ms;
        existing.parse_ms += parse_ms;
        existing.parse_hit &= parse_hit;
        existing.syntax_ms += syntax_ms;
        existing.syntax_hit &= syntax_hit;
        if !memoized && existing.memoized {
            existing.memoized = false;
            *diff_files_unmemoized += 1;
        }
    } else {
        *diff_files_rendered += 1;
        if !memoized {
            *diff_files_unmemoized += 1;
        }
        top_files.push(DiffFileSample {
            path: path.to_owned(),
            mode,
            lines,
            hunks,
            render_ms: ms,
            parse_ms,
            syntax_ms,
            parse_hit,
            syntax_hit,
            memoized,
        });
    }
}

thread_local! {
    static ACTIVE_VIEW: RefCell<Option<ActiveView>> = const { RefCell::new(None) };
    static DIFF_MEMO_DEPTH: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// Mark a diff build closure as running inside a `rune::memo` / `rune::memo::region` boundary.
#[inline]
pub fn in_diff_memo<R>(f: impl FnOnce() -> R) -> R {
    DIFF_MEMO_DEPTH.with(|d| d.set(d.get() + 1));
    let out = f();
    DIFF_MEMO_DEPTH.with(|d| d.set(d.get().saturating_sub(1)));
    out
}

#[inline]
pub fn is_in_diff_memo() -> bool {
    DIFF_MEMO_DEPTH.with(|d| d.get() > 0)
}

pub struct ViewGuard {
    active: bool,
}

pub fn begin_view(route: String, diff_mode: &'static str) -> ViewGuard {
    if !is_recording() {
        return ViewGuard { active: false };
    }
    ACTIVE_VIEW.with(|cell| {
        *cell.borrow_mut() = Some(ActiveView {
            route,
            diff_mode,
            started: Instant::now(),
            profiler_ui_ms: 0.0,
            spans: Vec::with_capacity(12),
            span_intervals: Vec::with_capacity(16),
            diff_files_rendered: 0,
            diff_files_unmemoized: 0,
            diff_lines_rendered: 0,
            diff_parse_hits: 0,
            diff_parse_misses: 0,
            diff_parse_ms: 0.0,
            syntax_hits: 0,
            syntax_builds: 0,
            syntax_ms: 0.0,
            history_visible_calls: 0,
            history_rows_built: 0,
            file_parse: BTreeMap::new(),
            file_syntax: BTreeMap::new(),
            top_files: Vec::new(),
        });
    });
    ViewGuard { active: true }
}

impl Drop for ViewGuard {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        let Some(mut v) = ACTIVE_VIEW.with(|cell| cell.borrow_mut().take()) else {
            return;
        };
        let total_view_ms = v.started.elapsed().as_secs_f64() * 1000.0;
        let app_view_ms = (total_view_ms - v.profiler_ui_ms).max(0.0);
        v.top_files.sort_by(|a, b| b.render_ms.total_cmp(&a.render_ms));
        v.top_files.truncate(MAX_TOP_FILES);
        let report = ViewReport {
            route: v.route,
            diff_mode: v.diff_mode,
            app_view_ms,
            profiler_ui_ms: v.profiler_ui_ms,
            spans: v.spans,
            span_intervals: v.span_intervals,
            diff_files_rendered: v.diff_files_rendered,
            diff_files_unmemoized: v.diff_files_unmemoized,
            diff_lines_rendered: v.diff_lines_rendered,
            diff_parse_hits: v.diff_parse_hits,
            diff_parse_misses: v.diff_parse_misses,
            diff_parse_ms: v.diff_parse_ms,
            syntax_hits: v.syntax_hits,
            syntax_builds: v.syntax_builds,
            syntax_ms: v.syntax_ms,
            history_visible_calls: v.history_visible_calls,
            history_rows_built: v.history_rows_built,
            top_files: v.top_files,
        };
        with_core(|core| {
            // If an earlier view never received an `Encoded` callback (e.g. headless test harness),
            // flush it as a ViewOnly frame so nothing is lost.
            if let Some(mut prev) = core.pending_view.replace(report) {
                prev.top_files.sort_by(|a, b| b.render_ms.total_cmp(&a.render_ms));
                prev.top_files.truncate(MAX_TOP_FILES);
                let sev = classify(prev.app_view_ms);
                let stages = RuneStages { view_ms: prev.app_view_ms, ..Default::default() };
                core.finish_frame(FrameSample {
                    seq: SYNTHETIC_SEQ.fetch_add(1, Ordering::Relaxed),
                    t_ms: elapsed_ms(),
                    outcome: OutcomeKind::ViewOnly,
                    total_ms: prev.app_view_ms,
                    update_ms: Some(prev.app_view_ms),
                    encode_ms: None,
                    input_to_frame_ms: None,
                    stages,
                    stage_intervals: Vec::new(),
                    cache: None,
                    view: Some(prev),
                    severity: sev,
                });
            }
        });
    }
}

/// Time a named sub-phase inside `app::view`.
#[inline]
pub fn view_span<R>(name: &'static str, f: impl FnOnce() -> R) -> R {
    if !is_recording() {
        return f();
    }
    let start = Instant::now();
    let out = f();
    let dur = start.elapsed();
    let ms = dur.as_secs_f64() * 1000.0;
    ACTIVE_VIEW.with(|cell| {
        if let Some(v) = cell.borrow_mut().as_mut() {
            v.add_span(name, ms);
            v.add_span_interval(name, start, dur);
        }
    });
    out
}

/// Time the profiler's own drawer build separately so it never inflates `app_view_ms`.
#[inline]
pub fn profiler_ui_span<R>(f: impl FnOnce() -> R) -> R {
    if !is_recording() {
        return f();
    }
    let start = Instant::now();
    let out = f();
    let ms = start.elapsed().as_secs_f64() * 1000.0;
    ACTIVE_VIEW.with(|cell| {
        if let Some(v) = cell.borrow_mut().as_mut() {
            v.profiler_ui_ms += ms;
        }
    });
    out
}

pub fn record_history_visible(total: usize, matched: usize, ms: f64) {
    if !is_recording() {
        return;
    }
    ACTIVE_VIEW.with(|cell| {
        if let Some(v) = cell.borrow_mut().as_mut() {
            v.history_visible_calls += 1;
            v.add_span("history::visible", ms);
        }
    });
    if ms >= 5.0 {
        event_timed(
            FlowCategory::Diff,
            "history::visible",
            format!("{matched}/{total} commits"),
            ms,
        );
    }
}

pub fn record_history_row_built() {
    if !is_recording() {
        return;
    }
    ACTIVE_VIEW.with(|cell| {
        if let Some(v) = cell.borrow_mut().as_mut() {
            v.history_rows_built += 1;
        }
    });
}

pub fn record_diff_parse(path: &str, hit: bool, ms: f64, hunks: usize, lines: usize, bytes: usize) {
    if !is_recording() {
        return;
    }
    let in_active_view = ACTIVE_VIEW.with(|cell| {
        if let Some(v) = cell.borrow_mut().as_mut() {
            if hit {
                v.diff_parse_hits += 1;
            } else {
                v.diff_parse_misses += 1;
                v.diff_parse_ms += ms;
                v.add_span("diff::parse", ms);
            }
            v.file_parse.insert(path.to_owned(), (ms, hit));
            true
        } else {
            false
        }
    });
    with_core(|core| {
        if !in_active_view && let Some(v) = core.pending_view.as_mut() {
            if hit {
                v.diff_parse_hits += 1;
            } else {
                v.diff_parse_misses += 1;
                v.diff_parse_ms += ms;
                add_span_to(&mut v.spans, "diff::parse", ms);
            }
        }
        if hit {
            core.cache_lifetime.parse_hits += 1;
        } else {
            core.cache_lifetime.parse_misses += 1;
            core.cache_lifetime.parse_total_ms += ms;
            if ms > core.cache_lifetime.parse_max_ms {
                core.cache_lifetime.parse_max_ms = ms;
            }
            if ms >= 5.0 {
                let sev = classify(ms);
                core.push_event(FlowEvent {
                    id: NEXT_EVENT_ID.fetch_add(1, Ordering::Relaxed),
                    t_ms: elapsed_ms(),
                    thread: current_thread_label(),
                    category: FlowCategory::Diff,
                    name: "diff::parse (cache miss)".into(),
                    detail: format!("{path} · {hunks} hunks · {lines} lines · {}", fmt_bytes(bytes)),
                    duration_ms: Some(ms),
                    severity: sev,
                });
            }
        }
    });
}

pub fn record_syntax_highlight(path: &str, lang: &str, hit: bool, ms: f64, lines: usize) {
    if !is_recording() {
        return;
    }
    let in_active_view = ACTIVE_VIEW.with(|cell| {
        if let Some(v) = cell.borrow_mut().as_mut() {
            if hit {
                v.syntax_hits += 1;
            } else {
                v.syntax_builds += 1;
                v.syntax_ms += ms;
                v.add_span("diff::syntax", ms);
            }
            v.file_syntax.insert(path.to_owned(), (ms, hit));
            true
        } else {
            false
        }
    });
    with_core(|core| {
        if !in_active_view && let Some(v) = core.pending_view.as_mut() {
            if hit {
                v.syntax_hits += 1;
            } else {
                v.syntax_builds += 1;
                v.syntax_ms += ms;
                add_span_to(&mut v.spans, "diff::syntax", ms);
            }
            if let Some(sample) = v.top_files.iter_mut().find(|f| f.path == path) {
                sample.syntax_ms += ms;
                sample.syntax_hit &= hit;
            }
        }
        if hit {
            core.cache_lifetime.syntax_hits += 1;
        } else {
            core.cache_lifetime.syntax_builds += 1;
            core.cache_lifetime.syntax_total_ms += ms;
            if ms > core.cache_lifetime.syntax_max_ms {
                core.cache_lifetime.syntax_max_ms = ms;
            }
            if ms >= 5.0 {
                let sev = classify(ms);
                core.push_event(FlowEvent {
                    id: NEXT_EVENT_ID.fetch_add(1, Ordering::Relaxed),
                    t_ms: elapsed_ms(),
                    thread: current_thread_label(),
                    category: FlowCategory::Diff,
                    name: format!("syntax::highlight ({lang})"),
                    detail: format!("{path} · {lines} lines"),
                    duration_ms: Some(ms),
                    severity: sev,
                });
            }
        }
    });
}

pub fn record_diff_hunks(
    path: &str,
    mode: &'static str,
    lines: usize,
    hunks: usize,
    ms: f64,
    memoized: bool,
) {
    if !is_recording() {
        return;
    }
    let in_active_view = ACTIVE_VIEW.with(|cell| {
        if let Some(v) = cell.borrow_mut().as_mut() {
            v.add_span("diff::hunks", ms);
            let (parse_ms, parse_hit) = v.file_parse.get(path).copied().unwrap_or((0.0, true));
            let (syntax_ms, syntax_hit) = v.file_syntax.get(path).copied().unwrap_or((0.0, true));
            merge_diff_file(
                &mut v.top_files,
                &mut v.diff_files_rendered,
                &mut v.diff_files_unmemoized,
                &mut v.diff_lines_rendered,
                path,
                mode,
                lines,
                hunks,
                ms,
                parse_ms,
                parse_hit,
                syntax_ms,
                syntax_hit,
                memoized,
            );
            true
        } else {
            false
        }
    });
    if !in_active_view {
        // Lazy `El::virtual_rows` builders run during Rune's commit/layout stage after
        // `app::view` returns, while `core.pending_view` holds the current frame's report.
        with_core(|core| {
            if let Some(v) = core.pending_view.as_mut() {
                add_span_to(&mut v.spans, "diff::hunks", ms);
                merge_diff_file(
                    &mut v.top_files,
                    &mut v.diff_files_rendered,
                    &mut v.diff_files_unmemoized,
                    &mut v.diff_lines_rendered,
                    path,
                    mode,
                    lines,
                    hunks,
                    ms,
                    0.0,
                    true,
                    0.0,
                    true,
                    memoized,
                );
                v.top_files.sort_by(|a, b| b.render_ms.total_cmp(&a.render_ms));
                v.top_files.truncate(MAX_TOP_FILES);
            }
        });
    }
}

pub fn record_cache_clear(reason: &str, evicted: usize) {
    if !is_recording() {
        return;
    }
    with_core(|core| {
        core.cache_lifetime.cache_clears += 1;
        core.cache_lifetime.cache_evicted_total += evicted as u64;
        core.cache_lifetime.last_clear_reason = reason.to_owned();
        core.push_event(FlowEvent {
            id: NEXT_EVENT_ID.fetch_add(1, Ordering::Relaxed),
            t_ms: elapsed_ms(),
            thread: current_thread_label(),
            category: FlowCategory::Cache,
            name: "diff::clear_cache".into(),
            detail: format!("{reason} · evicted {evicted} parsed files"),
            duration_ms: None,
            severity: if evicted > 0 { Severity::Warn } else { Severity::Info },
        });
    });
}

// ---------------------------------------------------------------------------
// General data-flow, backend, worker & poll event recording

pub fn event(category: FlowCategory, name: impl Into<String>, detail: impl Into<String>) {
    if !is_recording() {
        return;
    }
    let name = name.into();
    let detail = detail.into();
    with_core(|core| {
        core.push_event(FlowEvent {
            id: NEXT_EVENT_ID.fetch_add(1, Ordering::Relaxed),
            t_ms: elapsed_ms(),
            thread: current_thread_label(),
            category,
            name,
            detail,
            duration_ms: None,
            severity: Severity::Info,
        });
    });
}

pub fn event_timed(
    category: FlowCategory,
    name: impl Into<String>,
    detail: impl Into<String>,
    duration_ms: f64,
) {
    if !is_recording() {
        return;
    }
    let name = name.into();
    let detail = detail.into();
    let severity = match category {
        FlowCategory::Poll if duration_ms >= 5.0 => Severity::Warn,
        _ => classify(duration_ms),
    };
    with_core(|core| {
        if matches!(category, FlowCategory::Backend | FlowCategory::Worker) {
            let entry = core.backend_stats.entry(name.clone()).or_default();
            entry.count += 1;
            entry.total_ms += duration_ms;
            if duration_ms > entry.max_ms {
                entry.max_ms = duration_ms;
            }
            entry.last_detail = detail.clone();
        }
        core.push_event(FlowEvent {
            id: NEXT_EVENT_ID.fetch_add(1, Ordering::Relaxed),
            t_ms: elapsed_ms(),
            thread: current_thread_label(),
            category,
            name,
            detail,
            duration_ms: Some(duration_ms),
            severity,
        });
    });
}

/// Measure one `state::poll` subsystem call.
#[inline(always)]
pub fn poll_sub(name: &'static str, f: impl FnOnce() -> bool) -> bool {
    let start = is_recording().then(Instant::now);
    let changed = f();
    if let Some(start) = start {
        poll_finish(name, start, changed);
    }
    changed
}

fn poll_finish(name: &'static str, start: Instant, changed: bool) {
    let ms = start.elapsed().as_secs_f64() * 1000.0;
    with_core(|core| {
        let e = core.poll_stats.entry(name).or_default();
        e.count += 1;
        if changed {
            e.changed += 1;
        }
        e.total_ms += ms;
        if ms > e.max_ms {
            e.max_ms = ms;
        }
        if ms >= 2.0 {
            let sev = classify(ms);
            core.push_event(FlowEvent {
                id: NEXT_EVENT_ID.fetch_add(1, Ordering::Relaxed),
                t_ms: elapsed_ms(),
                thread: "ui",
                category: FlowCategory::Poll,
                name: format!("poll::{name}"),
                detail: if changed { "changed=true".into() } else { "changed=false".into() },
                duration_ms: Some(ms),
                severity: if sev == Severity::Info { Severity::Warn } else { sev },
            });
        }
    });
}

/// Snapshot of all profiler state for rendering the UI or exporting.
pub fn snapshot() -> Snapshot {
    with_core(|core| Snapshot {
        recording: is_recording(),
        total_frames: core.total_frames,
        slow_frames: core.slow_frames,
        freeze_frames: core.freeze_frames,
        frames: core.frames.iter().cloned().collect(),
        freezes: core.freezes.iter().cloned().collect(),
        events: core.events.iter().cloned().collect(),
        stage_totals: core.stage_totals.clone(),
        backend_stats: core.backend_stats.clone(),
        poll_stats: core.poll_stats.clone(),
        cache_lifetime: core.cache_lifetime.clone(),
        file_last_render: core.file_last_render.clone(),
    })
}

pub fn clear() {
    with_core(|core| {
        *core = Core::default();
    });
}

/// Human-readable byte formatting.
pub fn fmt_bytes(bytes: usize) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.2} MiB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{:.1} KiB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

/// Summarise a `Vec<FileDiff>` payload (count, total bytes, total lines).
pub fn files_summary(files: &[crate::state::FileDiff]) -> (usize, usize, usize) {
    let count = files.len();
    let bytes: usize = files.iter().map(|f| f.unified.len() + f.head.as_deref().map_or(0, str::len)).sum();
    let lines: usize = files.iter().map(|f| f.unified.lines().count()).sum();
    (count, bytes, lines)
}

// ---------------------------------------------------------------------------
// Export: Chrome Trace Event Format (Perfetto / chrome://tracing) & Text Summary

pub fn export_chrome_trace_json() -> String {
    let snap = snapshot();
    let mut trace_events: Vec<serde_json::Value> = Vec::new();
    // Process & thread metadata.
    trace_events.push(serde_json::json!({
        "name": "process_name", "ph": "M", "pid": 1, "tid": 1,
        "args": { "name": "Slice" }
    }));
    trace_events.push(serde_json::json!({
        "name": "thread_name", "ph": "M", "pid": 1, "tid": 1,
        "args": { "name": "UI Thread" }
    }));
    trace_events.push(serde_json::json!({
        "name": "thread_name", "ph": "M", "pid": 1, "tid": 2,
        "args": { "name": "Worker Threads" }
    }));

    for f in &snap.frames {
        let end_us = (f.t_ms * 1000.0) as u64;
        let dur_us = (f.total_ms * 1000.0).max(1.0) as u64;
        let fallback_start = end_us.saturating_sub(dur_us);
        // Derive frame bounds from real observed intervals when present so nested stages
        // and spans always sit cleanly inside their parent frame without overflowing it.
        let mut frame_start = fallback_start;
        let mut frame_end = end_us;
        if let Some(min_s) = f.stage_intervals.iter().map(|iv| iv.start_us).min() {
            frame_start = min_s;
        }
        if let Some(max_e) = f.stage_intervals.iter().map(|iv| iv.start_us.saturating_add(iv.dur_us)).max() {
            frame_end = frame_end.max(max_e);
        }
        if let Some(view) = &f.view {
            if let Some(min_v) = view.span_intervals.iter().map(|iv| iv.start_us).min() {
                frame_start = frame_start.min(min_v);
            }
            if let Some(max_v) = view.span_intervals.iter().map(|iv| iv.start_us.saturating_add(iv.dur_us)).max() {
                frame_end = frame_end.max(max_v);
            }
        }
        let frame_dur = frame_end.saturating_sub(frame_start).max(dur_us);
        let route = f.view.as_ref().map_or("", |v| v.route.as_str());
        let stage_summary: serde_json::Map<String, serde_json::Value> = f
            .stages
            .rows()
            .into_iter()
            .filter(|(_, ms)| *ms > 0.01)
            .map(|(n, ms)| (n.to_owned(), serde_json::json!(ms)))
            .collect();
        trace_events.push(serde_json::json!({
            "name": format!("Frame #{} ({})", f.seq, f.outcome.label()),
            "cat": "frame",
            "ph": "X",
            "ts": frame_start,
            "dur": frame_dur,
            "pid": 1,
            "tid": 1,
            "args": {
                "route": route,
                "total_ms": f.total_ms,
                "update_ms": f.update_ms,
                "encode_ms": f.encode_ms,
                "memo_hits": f.cache.map(|c| c.memo_hits),
                "memo_misses": f.cache.map(|c| c.memo_misses),
                "diff_files": f.view.as_ref().map(|v| v.diff_files_rendered),
                "diff_lines": f.view.as_ref().map(|v| v.diff_lines_rendered),
                "stages_ms": stage_summary,
            }
        }));
        for iv in &f.stage_intervals {
            trace_events.push(serde_json::json!({
                "name": iv.name,
                "cat": "rune.stage",
                "ph": "X",
                "ts": iv.start_us,
                "dur": iv.dur_us,
                "pid": 1,
                "tid": 1,
            }));
        }
        if let Some(view) = &f.view {
            for iv in &view.span_intervals {
                trace_events.push(serde_json::json!({
                    "name": iv.name,
                    "cat": "slice.view",
                    "ph": "X",
                    "ts": iv.start_us,
                    "dur": iv.dur_us,
                    "pid": 1,
                    "tid": 1,
                }));
            }
        }
    }

    for ev in &snap.events {
        let tid = if ev.thread == "ui" { 1 } else { 2 };
        let end_us = (ev.t_ms * 1000.0) as u64;
        if let Some(ms) = ev.duration_ms {
            let dur_us = (ms * 1000.0).max(1.0) as u64;
            let start_us = end_us.saturating_sub(dur_us);
            trace_events.push(serde_json::json!({
                "name": ev.name,
                "cat": ev.category.label(),
                "ph": "X",
                "ts": start_us,
                "dur": dur_us,
                "pid": 1,
                "tid": tid,
                "args": { "detail": ev.detail }
            }));
        } else {
            trace_events.push(serde_json::json!({
                "name": ev.name,
                "cat": ev.category.label(),
                "ph": "i",
                "s": "t",
                "ts": end_us,
                "pid": 1,
                "tid": tid,
                "args": { "detail": ev.detail }
            }));
        }
    }

    serde_json::to_string_pretty(&serde_json::json!({
        "displayTimeUnit": "ms",
        "traceEvents": trace_events,
    }))
    .unwrap_or_else(|_| "{}".into())
}

pub fn export_to_file() -> Result<PathBuf, String> {
    let path = if let Some(p) = std::env::var_os("SLICE_TRACE_OUT").filter(|p| !p.is_empty()) {
        let p = PathBuf::from(p);
        if let Some(parent) = p.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("Could not create {}: {e}", parent.display()))?;
        }
        p
    } else {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let dir = crate::theme::store::config_dir()
            .map(|d| d.join("traces"))
            .unwrap_or_else(std::env::temp_dir);
        std::fs::create_dir_all(&dir)
            .map_err(|e| format!("Could not create {}: {e}", dir.display()))?;
        dir.join(format!("slice-trace-{stamp}.json"))
    };
    let json = export_chrome_trace_json();
    std::fs::write(&path, json).map_err(|e| format!("Could not write {}: {e}", path.display()))?;
    Ok(path)
}

/// Concise diagnostic report suitable for pasting or sharing.
pub fn diagnostic_summary() -> String {
    let snap = snapshot();
    let mut out = String::new();
    out.push_str("=== Slice Profiler Summary ===\n");
    out.push_str(&format!(
        "Frames: {} total | {} slow (>=16.7ms) | {} freezes (>=50ms)\n",
        snap.total_frames, snap.slow_frames, snap.freeze_frames
    ));
    let cl = &snap.cache_lifetime;
    out.push_str(&format!(
        "Diff Cache: parse {} hits / {} misses ({:.1}ms total, {:.1}ms max) | syntax {} hits / {} builds ({:.1}ms total, {:.1}ms max) | {} clears ({} evicted, last: {})\n",
        cl.parse_hits,
        cl.parse_misses,
        cl.parse_total_ms,
        cl.parse_max_ms,
        cl.syntax_hits,
        cl.syntax_builds,
        cl.syntax_total_ms,
        cl.syntax_max_ms,
        cl.cache_clears,
        cl.cache_evicted_total,
        if cl.last_clear_reason.is_empty() { "none" } else { &cl.last_clear_reason }
    ));

    if !snap.freezes.is_empty() {
        out.push_str("\n--- Freeze Frames (>=50ms) ---\n");
        for f in snap.freezes.iter().rev().take(8) {
            let route = f.view.as_ref().map_or("—", |v| v.route.as_str());
            out.push_str(&format!(
                "#{:<5} {:>7.1}ms  {:24}  [{}]\n",
                f.seq,
                f.total_ms,
                route,
                f.stages.dominant_summary()
            ));
            if let Some(v) = &f.view {
                out.push_str(&format!(
                    "        app::view={:.1}ms  diff_files={} ({} unmemoized)  diff_lines={}  parse_miss={} ({:.1}ms)  syntax_build={} ({:.1}ms)\n",
                    v.app_view_ms,
                    v.diff_files_rendered,
                    v.diff_files_unmemoized,
                    v.diff_lines_rendered,
                    v.diff_parse_misses,
                    v.diff_parse_ms,
                    v.syntax_builds,
                    v.syntax_ms,
                ));
                for tf in v.top_files.iter().take(4) {
                    out.push_str(&format!(
                        "        file: {} ({} lines, {:.1}ms render, {:.1}ms parse, {:.1}ms syntax, {})\n",
                        tf.path,
                        tf.lines,
                        tf.render_ms,
                        tf.parse_ms,
                        tf.syntax_ms,
                        if tf.memoized { "memo" } else { "UNMEMOIZED" }
                    ));
                }
            }
        }
    }

    if !snap.backend_stats.is_empty() {
        out.push_str("\n--- Backend & Worker Calls ---\n");
        let mut rows: Vec<_> = snap.backend_stats.iter().collect();
        rows.sort_by(|a, b| b.1.max_ms.total_cmp(&a.1.max_ms));
        for (name, st) in rows.into_iter().take(10) {
            out.push_str(&format!(
                "{:<28} count={:<4} max={:>7.1}ms  total={:>7.1}ms  last: {}\n",
                name, st.count, st.max_ms, st.total_ms, st.last_detail
            ));
        }
    }

    out.push_str("\n--- Recent Data Flow (last 30) ---\n");
    for ev in snap.events.iter().rev().take(30) {
        let dur = ev
            .duration_ms
            .map(|d| format!(" ({d:.1}ms)"))
            .unwrap_or_default();
        out.push_str(&format!(
            "+{:>8.3}s [{}] {:<7} {}{}: {}\n",
            ev.t_ms / 1000.0,
            ev.thread,
            ev.category.label(),
            ev.name,
            dur,
            ev.detail
        ));
    }
    out
}

/// Seed realistic History + large PR trace data for the headless `profiler` scene.
pub fn seed_demo_scene() {
    clear();
    with_core(seed_demo_scene_inner);
}

fn seed_demo_scene_inner(core: &mut Core) {
    core.cache_lifetime = CacheLifetime {
        parse_hits: 312,
        parse_misses: 48,
        parse_total_ms: 64.2,
        parse_max_ms: 14.8,
        syntax_hits: 290,
        syntax_builds: 44,
        syntax_total_ms: 198.4,
        syntax_max_ms: 42.1,
        cache_clears: 3,
        cache_evicted_total: 96,
        last_clear_reason: "Reply::Patch (commit 9f8a21c)".into(),
    };
    core.backend_stats.insert(
        "local::Patch".into(),
        AggregateStat {
            count: 2,
            changed: 0,
            total_ms: 214.5,
            max_ms: 148.2,
            last_detail: "9f8a21c · 48 files · 1.42 MiB · 14,820 lines".into(),
        },
    );
    core.backend_stats.insert(
        "local::Stats".into(),
        AggregateStat {
            count: 5,
            changed: 0,
            total_ms: 185.0,
            max_ms: 44.3,
            last_detail: "batch 100 commits".into(),
        },
    );
    core.poll_stats.insert(
        "local",
        AggregateStat { count: 142, changed: 8, total_ms: 6.4, max_ms: 1.9, last_detail: String::new() },
    );
    core.poll_stats.insert(
        "pull_requests",
        AggregateStat { count: 142, changed: 2, total_ms: 2.1, max_ms: 0.4, last_detail: String::new() },
    );
    let sample_events = [
        (1200.0, "ui", FlowCategory::Nav, "navigate", "Changes -> History", None, Severity::Info),
        (1205.0, "bg", FlowCategory::Backend, "local::Stats", "batch 100 commits", Some(38.4), Severity::Warn),
        (2410.0, "ui", FlowCategory::Action, "history::open", "9f8a21c · Merge pull request #1482", None, Severity::Info),
        (2412.0, "ui", FlowCategory::Worker, "local::spawn_patch", "sha=9f8a21c", None, Severity::Info),
        (2560.0, "bg", FlowCategory::Backend, "local::Patch", "9f8a21c · 48 files · 1.42 MiB · 14,820 lines", Some(148.2), Severity::Freeze),
        (2562.0, "ui", FlowCategory::Cache, "diff::clear_cache", "Reply::Patch · evicted 48 parsed files", None, Severity::Warn),
        (2780.0, "ui", FlowCategory::Diff, "syntax::highlight (typescript)", "src/ledger/client.ts · 1,840 lines", Some(42.1), Severity::Warn),
    ];
    for (t_ms, thread, category, name, detail, duration_ms, severity) in sample_events {
        core.push_event(FlowEvent {
            id: NEXT_EVENT_ID.fetch_add(1, Ordering::Relaxed),
            t_ms,
            thread,
            category,
            name: name.into(),
            detail: detail.into(),
            duration_ms,
            severity,
        });
    }
    let normal_durations = [4.2, 5.1, 3.8, 6.4, 4.9, 21.4, 8.2, 412.8, 138.6, 126.4, 14.2, 94.5, 5.3, 4.1];
    for (idx, &dur) in normal_durations.iter().enumerate() {
        let is_big = dur >= 50.0;
        let stages = if is_big {
            RuneStages {
                redraw_ms: dur,
                runtime_ms: dur * 0.92,
                view_ms: dur * 0.34,
                commit_ms: dur * 0.72,
                layout_ms: dur * 0.28,
                text_ms: dur * 0.21,
                paint_ms: dur * 0.14,
                encode_ms: dur * 0.06,
                present_ms: dur * 0.02,
                ..Default::default()
            }
        } else {
            RuneStages {
                redraw_ms: dur,
                runtime_ms: dur * 0.75,
                view_ms: dur * 0.30,
                commit_ms: dur * 0.50,
                layout_ms: dur * 0.18,
                text_ms: dur * 0.08,
                paint_ms: dur * 0.20,
                encode_ms: dur * 0.18,
                present_ms: dur * 0.07,
                ..Default::default()
            }
        };
        let view = Some(ViewReport {
            route: if idx >= 7 && idx <= 11 {
                "History · commit 9f8a21c".into()
            } else {
                "History · list".into()
            },
            diff_mode: "Unified",
            app_view_ms: stages.view_ms,
            profiler_ui_ms: 0.35,
            spans: if is_big {
                vec![
                    SpanTiming { name: "history::detail", calls: 1, total_ms: stages.view_ms * 0.94, max_ms: stages.view_ms * 0.94 },
                    SpanTiming { name: "diff::hunks", calls: 48, total_ms: stages.view_ms * 0.85, max_ms: 28.4 },
                    SpanTiming { name: "diff::syntax", calls: 12, total_ms: stages.view_ms * 0.42, max_ms: 19.6 },
                    SpanTiming { name: "history::visible", calls: 4, total_ms: 2.8, max_ms: 0.9 },
                ]
            } else {
                vec![
                    SpanTiming { name: "history::list", calls: 1, total_ms: stages.view_ms * 0.55, max_ms: stages.view_ms * 0.55 },
                    SpanTiming { name: "history::visible", calls: 2, total_ms: 1.1, max_ms: 0.6 },
                ]
            },
            span_intervals: Vec::new(),
            diff_files_rendered: if is_big { 48 } else { 0 },
            diff_files_unmemoized: if is_big { 48 } else { 0 },
            diff_lines_rendered: if is_big { 14_820 } else { 0 },
            diff_parse_hits: if idx == 7 { 0 } else if is_big { 48 } else { 0 },
            diff_parse_misses: if idx == 7 { 48 } else { 0 },
            diff_parse_ms: if idx == 7 { 46.2 } else { 0.0 },
            syntax_hits: if idx == 7 { 0 } else if is_big { 44 } else { 0 },
            syntax_builds: if idx == 7 { 44 } else { 0 },
            syntax_ms: if idx == 7 { 142.8 } else { 0.0 },
            history_visible_calls: if is_big { 4 } else { 2 },
            history_rows_built: if idx == 11 { 500 } else { 0 },
            top_files: if is_big {
                vec![
                    DiffFileSample {
                        path: "src/ledger/client.ts".into(),
                        mode: "Unified",
                        lines: 1840,
                        hunks: 14,
                        render_ms: 28.4,
                        parse_ms: if idx == 7 { 8.1 } else { 0.0 },
                        syntax_ms: if idx == 7 { 42.1 } else { 0.0 },
                        parse_hit: idx != 7,
                        syntax_hit: idx != 7,
                        memoized: false,
                    },
                    DiffFileSample {
                        path: "package-lock.json".into(),
                        mode: "Unified",
                        lines: 4210,
                        hunks: 6,
                        render_ms: 24.9,
                        parse_ms: if idx == 7 { 14.8 } else { 0.0 },
                        syntax_ms: if idx == 7 { 38.5 } else { 0.0 },
                        parse_hit: idx != 7,
                        syntax_hit: idx != 7,
                        memoized: false,
                    },
                    DiffFileSample {
                        path: "src/api/refunds.ts".into(),
                        mode: "Unified",
                        lines: 920,
                        hunks: 9,
                        render_ms: 11.2,
                        parse_ms: 0.0,
                        syntax_ms: 0.0,
                        parse_hit: true,
                        syntax_hit: true,
                        memoized: false,
                    },
                ]
            } else {
                Vec::new()
            },
        });
        core.finish_frame(FrameSample {
            seq: idx as u64 + 1,
            t_ms: 1200.0 + idx as f64 * 250.0,
            outcome: OutcomeKind::Drawn,
            total_ms: dur,
            update_ms: Some(dur * 0.92),
            encode_ms: Some(dur * 0.08),
            input_to_frame_ms: if is_big { Some(dur + 4.2) } else { None },
            stages,
            stage_intervals: Vec::new(),
            cache: Some(CacheCounts {
                memo_hits: if is_big { 4 } else { 24 },
                memo_misses: if is_big { 48 } else { 1 },
                paint_hits: if is_big { 32 } else { 180 },
                paint_misses: if is_big { 18420 } else { 12 },
            }),
            view,
            severity: classify(dur),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct ResetGuard;
    impl Drop for ResetGuard {
        fn drop(&mut self) {
            set_recording(false);
            clear();
        }
    }

    #[test]
    fn polling_preserves_results_and_counts_changes_only_while_recording() {
        let _reset = ResetGuard;
        clear();
        set_recording(false);
        assert!(poll_sub("local", || true));
        assert!(snapshot().poll_stats.is_empty());

        set_recording(true);
        assert!(!poll_sub("local", || false));
        assert!(poll_sub("local", || true));
        let snap = snapshot();
        let stat = &snap.poll_stats["local"];
        assert_eq!((stat.count, stat.changed), (2, 1));
    }

    #[test]
    fn captures_view_spans_diff_metrics_and_chrome_trace() {
        let _reset = ResetGuard;
        clear();
        set_recording(true);

        {
            let _v = begin_view("History · a1b2c3d".into(), "Unified");
            view_span("history::detail", || {
                record_diff_parse("src/big.ts", false, 12.5, 4, 800, 32_000);
                record_syntax_highlight("src/big.ts", "typescript", false, 18.2, 800);
                record_diff_hunks("src/big.ts", "Unified", 800, 4, 34.0, false);
            });
            profiler_ui_span(|| {});
        }
        // Start a second view so the first pending view flushes as ViewOnly without Rune host.
        {
            let _v = begin_view("History · list".into(), "Unified");
            record_history_visible(500, 500, 1.2);
            record_history_row_built();
        }

        event(FlowCategory::Action, "history::open", "a1b2c3d");
        event_timed(FlowCategory::Backend, "local::Patch", "a1b2c3d · 1 file", 84.5);
        record_cache_clear("Reply::Patch (a1b2c3d)", 12);

        let snap = snapshot();
        assert_eq!(snap.frames.len(), 1);
        let f = &snap.frames[0];
        let v = f.view.as_ref().expect("view report");
        assert_eq!(v.route, "History · a1b2c3d");
        assert_eq!(v.diff_files_rendered, 1);
        assert_eq!(v.diff_files_unmemoized, 1);
        assert_eq!(v.diff_lines_rendered, 800);
        assert_eq!(v.diff_parse_misses, 1);
        assert_eq!(v.syntax_builds, 1);
        assert_eq!(v.top_files.len(), 1);
        assert_eq!(v.top_files[0].path, "src/big.ts");
        assert!(!v.top_files[0].memoized);

        assert_eq!(snap.cache_lifetime.cache_clears, 1);
        assert_eq!(snap.cache_lifetime.cache_evicted_total, 12);
        assert!(snap.backend_stats.contains_key("local::Patch"));

        let trace_json = export_chrome_trace_json();
        let parsed: serde_json::Value = serde_json::from_str(&trace_json).expect("valid trace json");
        let events = parsed["traceEvents"].as_array().expect("traceEvents array");
        assert!(events.iter().any(|e| e["name"] == "local::Patch" && e["ph"] == "X"));
        assert!(events.iter().any(|e| e["name"] == "history::open" && e["ph"] == "i"));

        let summary = diagnostic_summary();
        assert!(summary.contains("Slice Profiler Summary"));
        assert!(summary.contains("local::Patch"));
    }

    #[test]
    fn demo_scene_populates_freezes_and_events() {
        let _reset = ResetGuard;
        seed_demo_scene();
        let snap = snapshot();
        assert!(!snap.frames.is_empty());
        assert!(!snap.freezes.is_empty());
        assert!(!snap.events.is_empty());
        assert!(snap.freezes.iter().all(|f| f.total_ms >= FREEZE_MS));
    }
}
