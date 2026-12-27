//! In-app debugger & profiler drawer (`Ctrl+Shift+I` / `F12` / `--profiler`).
//!
//! Displays live Rune frame-stage waterfalls, freeze snapshots, chronological data-flow
//! events across UI and worker threads, live History & Diff cache diagnostics, and
//! cumulative hotspots. Follows Slice's theme tokens (`theme::colors` / `theme::kit`).

use rune::{Color, El, ScrollSpec, TextEdit, Tx, col, el, row, spacer, text};
use rune_kit::{
    Button, ButtonVariant, ControlSize, CopyButton, IconButton, IconButtonVariant, Kit,
    SegmentedControl, SegmentedMetrics, TextInput,
};

use crate::icons;
use crate::profiler::{
    self, DiffFileSample, FlowCategory, FlowEvent, FrameSample, Severity, Snapshot,
};
use crate::state::{DiffMode, Route, State};
use crate::theme::{colors, size, tint, ty};
use crate::ui;
use crate::views::diff;

/// Tabs inside the profiler drawer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ProfilerTab {
    #[default]
    Frames,
    Flow,
    HistoryDiff,
    Hotspots,
}

impl ProfilerTab {
    const ALL: [Self; 4] = [Self::Frames, Self::Flow, Self::HistoryDiff, Self::Hotspots];
    const LABELS: [&'static str; 4] = ["Frames", "Flow", "Diffs", "Hotspots"];

    fn index(self) -> usize {
        match self {
            Self::Frames => 0,
            Self::Flow => 1,
            Self::HistoryDiff => 2,
            Self::Hotspots => 3,
        }
    }
}

/// Filter chips on the Data Flow tab.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FlowFilter {
    #[default]
    All,
    Actions,
    Workers,
    DiffCache,
    Poll,
    SlowOnly,
}

impl FlowFilter {
    const ALL: [Self; 6] = [
        Self::All,
        Self::Actions,
        Self::Workers,
        Self::DiffCache,
        Self::Poll,
        Self::SlowOnly,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Actions => "Nav / Act",
            Self::Workers => "Worker / IO",
            Self::DiffCache => "Diff / Cache",
            Self::Poll => "Poll",
            Self::SlowOnly => "Slow / Freeze",
        }
    }

    fn matches(self, ev: &FlowEvent) -> bool {
        match self {
            Self::All => true,
            Self::Actions => matches!(ev.category, FlowCategory::Nav | FlowCategory::Action),
            Self::Workers => matches!(ev.category, FlowCategory::Worker | FlowCategory::Backend),
            Self::DiffCache => matches!(ev.category, FlowCategory::Diff | FlowCategory::Cache),
            Self::Poll => ev.category == FlowCategory::Poll,
            Self::SlowOnly => ev.severity != Severity::Info,
        }
    }
}

/// View-local state embedded in `State`.
#[derive(Default)]
pub struct ProfilerUi {
    pub open: bool,
    pub tab: ProfilerTab,
    pub filter: FlowFilter,
    pub search: TextEdit,
    /// Explicitly selected frame sequence number on the Frames tab.
    pub selected_seq: Option<u64>,
}

pub fn toggle(s: &mut State) {
    s.profiler_ui.open = !s.profiler_ui.open;
    if s.profiler_ui.open && !profiler::is_recording() {
        profiler::set_recording(true);
    }
}

pub fn open(s: &mut State) {
    s.profiler_ui.open = true;
    if !profiler::is_recording() {
        profiler::set_recording(true);
    }
}

/// Headless scene: History open with the profiler drawer populated with realistic freeze data.
pub fn scene(s: &mut State) {
    crate::views::history::scene_many_files(s);
    profiler::seed_demo_scene();
    s.profiler_ui.open = true;
    s.profiler_ui.tab = ProfilerTab::Frames;
}

/// Headless scene: Data Flow tab open.
pub fn scene_flow(s: &mut State) {
    scene(s);
    s.profiler_ui.tab = ProfilerTab::Flow;
}

/// Headless scene: History & Diffs inspector tab open.
pub fn scene_diffs(s: &mut State) {
    scene(s);
    s.profiler_ui.tab = ProfilerTab::HistoryDiff;
}

/// Render the docked right-hand profiler drawer when open.
pub fn view(s: &State, window_w: f32, k: &Kit) -> El {
    profiler::profiler_ui_span(|| view_inner(s, window_w, k))
}

fn view_inner(s: &State, window_w: f32, k: &Kit) -> El {
    let m = colors();
    let snap = profiler::snapshot();
    // Fit comfortably down to 960×600 without ever pushing past the window edge.
    let width = if window_w > 0.0 && window_w < 1120.0 { 360.0 } else { 440.0 };

    let body = match s.profiler_ui.tab {
        ProfilerTab::Frames => frames_tab(s, &snap, k),
        ProfilerTab::Flow => flow_tab(s, &snap, k),
        ProfilerTab::HistoryDiff => diffs_tab(s, &snap, k),
        ProfilerTab::Hotspots => hotspots_tab(&snap),
    };

    col()
        .key("profiler/drawer")
        .w(width)
        .h_full()
        .min_h(0.0)
        .fill(m.pane)
        .border_sides([0.0, 0.0, 0.0, 1.0], m.border)
        .child(header(&snap, k))
        .child(tab_bar(s, width - 24.0, k))
        .child(
            col()
                .key("profiler/scroll")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec::default())
                .child(col().w_full().px(12.0).py(12.0).gap(12.0).child(body)),
        )
}

fn header(snap: &Snapshot, k: &Kit) -> El {
    let m = colors();
    let rec = snap.recording;
    let status_dot = el()
        .size(7.0, 7.0)
        .radius(3.5)
        .fill(if rec { m.success } else { m.fg_faint })
        .a11y_hidden();

    let summary_text = profiler::diagnostic_summary();

    row()
        .key("profiler/header")
        .w_full()
        .h(size::TOOLBAR_H)
        .px(12.0)
        .gap(6.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], m.border)
        .child(status_dot)
        .child(
            text("Profiler")
                .font(ty::ROW_TITLE)
                .color(m.fg)
                .shrink()
                .truncate(),
        )
        .child(spacer())
        .child(
            Button::new(if rec { "Pause" } else { "Record" })
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .help(if rec { "Pause capturing frames and events" } else { "Resume capturing" })
                .on_press(|_s: &mut State| {
                    profiler::toggle_recording();
                })
                .build(k)
                .key("profiler/toggle-rec"),
        )
        .child(
            Button::new("Clear")
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .help("Clear recorded frames, freezes, and events")
                .on_press(|s: &mut State| {
                    profiler::clear();
                    s.profiler_ui.selected_seq = None;
                })
                .build(k)
                .key("profiler/clear"),
        )
        .child(
            CopyButton::new(summary_text)
                .label("Copy diagnostic summary")
                .control_size(ControlSize::Small)
                .on_copy(|s: &mut State, tx: &mut Tx| {
                    s.toast("Copied profiler summary", false, tx);
                })
                .build(k)
                .key("profiler/copy"),
        )
        .child(
            IconButton::new(&icons::CLOUD_DOWNLOAD)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .label("Export Chrome Trace JSON (Perfetto)")
                .on_press(|s: &mut State, tx: &mut Tx| match profiler::export_to_file() {
                    Ok(path) => s.toast(format!("Trace saved: {}", path.display()), false, tx),
                    Err(e) => s.toast(e, true, tx),
                })
                .build(k)
                .key("profiler/export"),
        )
        .child(
            IconButton::new(&icons::X)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .label("Close profiler")
                .shortcut("Ctrl ⇧ I")
                .on_press(|s: &mut State| s.profiler_ui.open = false)
                .build(k)
                .key("profiler/close"),
        )
}

fn tab_bar(s: &State, tab_w: f32, k: &Kit) -> El {
    let m = colors();
    let mut tk = k.clone();
    tk.metrics.segmented = Some(SegmentedMetrics { height: 28.0, ..SegmentedMetrics::kit(k) });
    tk.c.bg_base = m.raised;
    row()
        .key("profiler/tabs")
        .w_full()
        .px(12.0)
        .py(8.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], m.border)
        .child(
            SegmentedControl::new(&ProfilerTab::LABELS, Some(s.profiler_ui.tab.index()))
                .label("Profiler sections")
                .as_tabs()
                .width(Some(tab_w))
                .on_pick(|s: &mut State, i: usize, _tx: &mut Tx| {
                    if let Some(&tab) = ProfilerTab::ALL.get(i) {
                        s.profiler_ui.tab = tab;
                    }
                })
                .build(&tk)
                .key("profiler/tab-seg"),
        )
}

// ---------------------------------------------------------------------------
// Tab 1: Frames & Freeze Waterfall

fn frames_tab(s: &State, snap: &Snapshot, k: &Kit) -> El {
    let m = colors();
    let last_ms = snap.frames.last().map_or(0.0, |f| f.total_ms);
    let worst_ms = snap
        .freezes
        .iter()
        .chain(snap.frames.iter())
        .map(|f| f.total_ms)
        .fold(0.0f64, f64::max);
    let cache = diff::model::cache_info();
    let cl = &snap.cache_lifetime;
    let hit_pct = if cl.parse_hits + cl.parse_misses > 0 {
        format!(
            "{}%",
            (cl.parse_hits * 100) / (cl.parse_hits + cl.parse_misses)
        )
    } else {
        "—".into()
    };

    let kpis = row()
        .w_full()
        .gap(6.0)
        .child(kpi("Last", &fmt_ms(last_ms), severity_color(last_ms)))
        .child(kpi("Peak", &fmt_ms(worst_ms), severity_color(worst_ms)))
        .child(kpi(
            "Freezes",
            &format!("{}", snap.freeze_frames),
            if snap.freeze_frames > 0 { m.danger } else { m.fg },
        ))
        .child(kpi(
            "Diff cache",
            &format!("{} · {hit_pct}", cache.entries),
            m.fg,
        ));

    // Resolve which frame to inspect: explicit selection -> latest freeze -> latest frame.
    let selected = s
        .profiler_ui
        .selected_seq
        .and_then(|seq| {
            snap.frames
                .iter()
                .rev()
                .chain(snap.freezes.iter().rev())
                .find(|f| f.seq == seq)
        })
        .or_else(|| snap.freezes.last())
        .or_else(|| snap.frames.last());

    let mut out = col().key("profiler/frames-body").w_full().gap(12.0).child(kpis.key("profiler/kpis"));
    out = out.child(frame_chart(snap, selected.map(|f| f.seq), k).key("profiler/chart-card"));

    if !snap.freezes.is_empty() {
        out = out.child(freeze_list(snap, selected.map(|f| f.seq), k).key("profiler/freezes-card"));
    }

    if let Some(frame) = selected {
        out = out.child(frame_detail(frame).key("profiler/detail-card"));
    } else {
        out = out.child(
            muted_card("No frames captured yet. Interact with History or Pull requests to record timing.")
                .key("profiler/empty-card"),
        );
    }
    out
}

fn frame_chart(snap: &Snapshot, selected_seq: Option<u64>, k: &Kit) -> El {
    let m = colors();
    let slice_start = snap.frames.len().saturating_sub(64);
    let recent = &snap.frames[slice_start..];
    let peak = recent
        .iter()
        .map(|f| f.total_ms)
        .fold(profiler::FREEZE_MS, f64::max);

    let mut bars = row()
        .key("profiler/bars")
        .w_full()
        .h(68.0)
        .items_end()
        .gap(2.0)
        .px(6.0)
        .pt(6.0)
        .pb(4.0)
        .radius(size::RADIUS_MD)
        .fill(m.bg)
        .border(1.0, m.border);

    if recent.is_empty() {
        bars = bars.center().child(text("Waiting for frames…").font(ty::META).color(m.fg_faint));
    } else {
        for f in recent {
            let frac = (f.total_ms / peak).clamp(0.06, 1.0) as f32;
            let bar_h = (frac * 56.0).max(3.0);
            let is_sel = selected_seq == Some(f.seq);
            let fill = match f.severity {
                Severity::Freeze => m.danger,
                Severity::Warn => m.warning,
                Severity::Info => {
                    if is_sel {
                        m.primary
                    } else {
                        tint(m.bg, m.primary, 0.45)
                    }
                }
            };
            let seq = f.seq;
            let route = f.view.as_ref().map_or("—", |v| v.route.as_str());
            let tip = format!("Frame #{seq} · {} · {route}", fmt_ms(f.total_ms));
            let bar = col()
                .key(format!("profiler/bar/{seq}"))
                .grow(1.0)
                .min_w(2.0)
                .h_full()
                .justify_end()
                .help(tip)
                .child(
                    el()
                        .w_full()
                        .h(bar_h)
                        .radius(1.5)
                        .fill(fill)
                        .border(if is_sel { 1.0 } else { 0.0 }, m.fg),
                );
            bars = bars.child(ui::pressable(bar, k).on_press(move |s: &mut State| {
                s.profiler_ui.selected_seq = Some(seq);
            }));
        }
    }

    card(
        "Frame timeline (last 64)",
        Some(&format!("scale 0–{} · yellow ≥16.7ms · red ≥50ms", fmt_ms(peak))),
    )
    .child(bars)
}

fn freeze_list(snap: &Snapshot, selected_seq: Option<u64>, k: &Kit) -> El {
    let m = colors();
    let mut c = card(
        &format!("Freeze snapshots ({})", snap.freezes.len()),
        Some("Pinned ≥50ms spikes · click to inspect"),
    );
    for f in snap.freezes.iter().rev().take(6) {
        let seq = f.seq;
        let active = selected_seq == Some(seq);
        let route = f.view.as_ref().map_or("—", |v| v.route.as_str());
        let dom = f.stages.dominant_summary();
        let diff_tag = f
            .view
            .as_ref()
            .filter(|v| v.diff_files_rendered > 0)
            .map(|v| format!("{}f / {}L", v.diff_files_rendered, v.diff_lines_rendered))
            .unwrap_or_default();

        let item = col()
            .key(format!("profiler/freeze/{seq}"))
            .w_full()
            .px(8.0)
            .py(6.0)
            .gap(2.0)
            .child(
                row()
                    .w_full()
                    .gap(6.0)
                    .center_y()
                    .child(text(format!("#{seq}")).font(ty::META_MONO).color(m.fg_faint))
                    .child(
                        text(route.to_owned())
                            .font(ty::LABEL_MEDIUM)
                            .color(m.fg)
                            .truncate()
                            .grow(1.0)
                            .shrink()
                            .min_w(0.0),
                    )
                    .children((!diff_tag.is_empty()).then(|| {
                        text(diff_tag).font(ty::META_MONO).color(m.fg_muted)
                    }))
                    .child(text(fmt_ms(f.total_ms)).font(ty::COUNT).color(m.danger)),
            )
            .children((!dom.is_empty()).then(|| {
                text(dom).font(ty::META).color(m.fg_muted).truncate()
            }));

        c = c.child(
            ui::pages_list_option(item, k, active)
                .press_on_return()
                .on_press(move |s: &mut State| s.profiler_ui.selected_seq = Some(seq)),
        );
    }
    c
}

fn frame_detail(f: &FrameSample) -> El {
    let m = colors();
    let route = f.view.as_ref().map_or("No view rebuild", |v| v.route.as_str());
    let mode = f.view.as_ref().map_or("", |v| v.diff_mode);
    let mut sub = format!(
        "Frame #{} · {} · {} · {}",
        f.seq,
        f.outcome.label(),
        fmt_ms(f.total_ms),
        fmt_sec(f.t_ms),
    );
    if let Some(in_ms) = f.input_to_frame_ms {
        sub.push_str(&format!(" · input->frame {}", fmt_ms(in_ms)));
    }
    let mut c = card(&format!("Inspect: {route}"), Some(&sub));

    // Rune engine stage waterfall.
    let denom = f.total_ms.max(0.1);
    let stage_rows: Vec<_> = f
        .stages
        .rows()
        .into_iter()
        .filter(|(_, ms)| *ms >= 0.05)
        .collect();
    if !stage_rows.is_empty() {
        c = c.child(ui::eyebrow("Rune engine stages (nested CPU wall-time)"));
        for (name, ms) in stage_rows {
            c = c.child(timing_bar(name, ms, denom, severity_color(ms)));
        }
    }

    // Rune memo & paint cache counts.
    if let Some(cache) = f.cache {
        let memo_tot = cache.memo_hits + cache.memo_misses;
        let paint_tot = cache.paint_hits + cache.paint_misses;
        c = c.child(
            row()
                .w_full()
                .gap(8.0)
                .flex_wrap()
                .child(badge_kv(
                    "Memo",
                    &format!("{} hit / {} miss", cache.memo_hits, cache.memo_misses),
                    if memo_tot > 0 && cache.memo_misses > cache.memo_hits { m.warning } else { m.fg_muted },
                ))
                .child(badge_kv(
                    "Paint",
                    &format!("{} hit / {} miss", cache.paint_hits, cache.paint_misses),
                    if paint_tot > 0 && cache.paint_misses > 500 { m.warning } else { m.fg_muted },
                )),
        );
    }

    // Slice app::view breakdown.
    if let Some(v) = &f.view {
        c = c.child(
            row()
                .w_full()
                .pt(4.0)
                .border_sides([1.0, 0.0, 0.0, 0.0], m.border)
                .gap(8.0)
                .center_y()
                .child(ui::eyebrow("Slice view breakdown"))
                .child(spacer())
                .child(
                    text(format!(
                        "app {} · ui {} · {mode}",
                        fmt_ms(v.app_view_ms),
                        fmt_ms(v.profiler_ui_ms)
                    ))
                    .font(ty::META)
                    .color(m.fg_faint),
                ),
        );

        let v_denom = v.app_view_ms.max(0.1);
        let mut spans = v.spans.clone();
        spans.sort_by(|a, b| b.total_ms.total_cmp(&a.total_ms));
        for sp in spans.iter().take(8) {
            let label = if sp.calls > 1 {
                format!("{} (×{})", sp.name, sp.calls)
            } else {
                sp.name.to_owned()
            };
            c = c.child(timing_bar(&label, sp.total_ms, v_denom, severity_color(sp.total_ms)));
        }

        // Diff pipeline summary for this frame.
        if v.diff_files_rendered > 0 || v.history_visible_calls > 0 || v.history_rows_built > 0 {
            let unmemo_color = if v.diff_files_unmemoized > 0 { m.warning } else { m.fg_muted };
            c = c.child(
                row()
                    .w_full()
                    .gap(6.0)
                    .flex_wrap()
                    .children((v.diff_files_rendered > 0).then(|| {
                        badge_kv(
                            "Diffs",
                            &format!(
                                "{} files ({} unmemo) · {} lines",
                                v.diff_files_rendered,
                                v.diff_files_unmemoized,
                                v.diff_lines_rendered
                            ),
                            unmemo_color,
                        )
                    }))
                    .children((v.diff_parse_hits + v.diff_parse_misses > 0).then(|| {
                        badge_kv(
                            "Parse",
                            &format!(
                                "{} hit / {} miss ({})",
                                v.diff_parse_hits,
                                v.diff_parse_misses,
                                fmt_ms(v.diff_parse_ms)
                            ),
                            if v.diff_parse_misses > 0 { m.warning } else { m.fg_muted },
                        )
                    }))
                    .children((v.syntax_hits + v.syntax_builds > 0).then(|| {
                        badge_kv(
                            "Syntax",
                            &format!(
                                "{} hit / {} build ({})",
                                v.syntax_hits,
                                v.syntax_builds,
                                fmt_ms(v.syntax_ms)
                            ),
                            if v.syntax_builds > 0 { m.warning } else { m.fg_muted },
                        )
                    }))
                    .children((v.history_visible_calls > 0 || v.history_rows_built > 0).then(|| {
                        badge_kv(
                            "History",
                            &format!("visible ×{} · rows built {}", v.history_visible_calls, v.history_rows_built),
                            m.fg_muted,
                        )
                    })),
            );
        }

        if !v.top_files.is_empty() {
            c = c.child(ui::eyebrow("Slowest diff files this frame"));
            for tf in v.top_files.iter().take(6) {
                c = c.child(top_file_row(tf));
            }
        }
    }

    c
}

fn top_file_row(tf: &DiffFileSample) -> El {
    let m = colors();
    let mut flags = Vec::new();
    if !tf.memoized {
        flags.push("unmemoized");
    }
    if !tf.parse_hit {
        flags.push("parse-miss");
    }
    if !tf.syntax_hit {
        flags.push("syntax-build");
    }
    let meta = format!(
        "{} · {} lines · {} hunks{}{}{}",
        tf.mode,
        tf.lines,
        tf.hunks,
        if tf.parse_ms >= 0.1 { format!(" · parse {}", fmt_ms(tf.parse_ms)) } else { String::new() },
        if tf.syntax_ms >= 0.1 { format!(" · syn {}", fmt_ms(tf.syntax_ms)) } else { String::new() },
        if flags.is_empty() { String::new() } else { format!(" · {}", flags.join(", ")) }
    );
    col()
        .w_full()
        .gap(1.0)
        .child(
            row()
                .w_full()
                .gap(6.0)
                .center_y()
                .child(
                    text(tf.path.clone())
                        .font(ty::META_MONO)
                        .color(m.fg)
                        .truncate_head()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0),
                )
                .child(
                    text(fmt_ms(tf.render_ms))
                        .font(ty::COUNT)
                        .color(severity_color(tf.render_ms)),
                ),
        )
        .child(
            text(meta)
                .font(ty::META)
                .color(if !tf.memoized { m.warning } else { m.fg_muted })
                .truncate(),
        )
}

// ---------------------------------------------------------------------------
// Tab 2: Chronological Data Flow

fn flow_tab(s: &State, snap: &Snapshot, k: &Kit) -> El {
    let m = colors();
    let q = s.profiler_ui.search.text.trim().to_lowercase();
    let filter = s.profiler_ui.filter;

    let mut chips = row().w_full().gap(4.0).flex_wrap();
    for f in FlowFilter::ALL {
        let active = filter == f;
        chips = chips.child(
            Button::new(f.label())
                .variant(if active { ButtonVariant::Neutral } else { ButtonVariant::Ghost })
                .control_size(ControlSize::Mini)
                .pressed(active)
                .on_press(move |s: &mut State| s.profiler_ui.filter = f)
                .build(k)
                .key(format!("profiler/flow-filter/{}", f.label())),
        );
    }

    let search = TextInput::new(&s.profiler_ui.search)
        .placeholder("Filter events by SHA, path, PR, or stage")
        .label("Filter data flow events")
        .leading_icon(&icons::SEARCH)
        .width(None)
        .clear_button()
        .on_edit(|s: &mut State| &mut s.profiler_ui.search)
        .build(k)
        .key("profiler/flow-search")
        .w_full();

    let matching: Vec<&FlowEvent> = snap
        .events
        .iter()
        .rev()
        .filter(|ev| {
            filter.matches(ev)
                && (q.is_empty()
                    || ev.name.to_lowercase().contains(&q)
                    || ev.detail.to_lowercase().contains(&q)
                    || ev.category.label().to_lowercase().contains(&q))
        })
        .take(120)
        .collect();

    let mut list = col().w_full().gap(4.0);
    if matching.is_empty() {
        list = list.child(muted_card("No matching data-flow events yet."));
    } else {
        for ev in matching {
            list = list.child(flow_row(ev));
        }
    }

    col()
        .w_full()
        .gap(8.0)
        .child(chips)
        .child(search)
        .child(
            row()
                .w_full()
                .center_y()
                .child(ui::eyebrow(&format!("Timeline ({} captured, newest first)", snap.events.len())))
                .child(spacer())
                .child(text("ui = main thread · bg = worker").font(ty::META).color(m.fg_faint)),
        )
        .child(list)
}

fn flow_row(ev: &FlowEvent) -> El {
    let m = colors();
    let accent = match ev.severity {
        Severity::Freeze => m.danger,
        Severity::Warn => m.warning,
        Severity::Info => match ev.category {
            FlowCategory::Action | FlowCategory::Nav => m.primary,
            FlowCategory::Backend | FlowCategory::Worker => m.success,
            FlowCategory::Cache => m.warning,
            _ => m.fg_muted,
        },
    };
    let bg = match ev.severity {
        Severity::Freeze => tint(m.surface, m.danger, 0.12),
        Severity::Warn => tint(m.surface, m.warning, 0.08),
        Severity::Info => m.surface,
    };

    col()
        .key(format!("profiler/ev/{}", ev.id))
        .w_full()
        .px(8.0)
        .py(6.0)
        .gap(2.0)
        .radius(size::RADIUS_MD)
        .fill(bg)
        .border(1.0, if ev.severity == Severity::Freeze { tint(m.surface, m.danger, 0.45) } else { m.border })
        .child(
            row()
                .w_full()
                .gap(6.0)
                .center_y()
                .child(text(fmt_sec(ev.t_ms)).font(ty::META_MONO).color(m.fg_faint))
                .child(pill_tag(ev.thread, m.fg_muted))
                .child(pill_tag(ev.category.label(), accent))
                .child(
                    text(ev.name.clone())
                        .font(ty::LABEL_MEDIUM)
                        .color(m.fg)
                        .truncate()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0),
                )
                .children(ev.duration_ms.map(|ms| {
                    text(fmt_ms(ms)).font(ty::COUNT).color(severity_color(ms))
                })),
        )
        .children((!ev.detail.is_empty()).then(|| {
            text(ev.detail.clone())
                .font(ty::META_MONO)
                .color(m.fg_muted)
                .wrap()
        }))
}

// ---------------------------------------------------------------------------
// Tab 3: Live History & Diffs Inspector

fn diffs_tab(s: &State, snap: &Snapshot, _k: &Kit) -> El {
    let m = colors();
    let mode = match s.diff_mode {
        DiffMode::Unified => "Unified",
        DiffMode::Split => "Split",
    };
    let workspace = match s.local.location() {
        Some(crate::local::Location::Local(_)) => "Local Git",
        Some(crate::local::Location::Remote { host, .. }) => host.as_str(),
        None => "Demo workspace",
    };

    let mut state_card = card("Live pipeline state", Some(&format!("{workspace} · {mode} diff")));
    state_card = state_card
        .child(kv_row("Route", &format!("{:?}", s.route), m.fg))
        .child(kv_row("Branch", &s.branch().name, m.fg))
        .child(kv_row(
            "Local worker",
            s.local.progress.unwrap_or(if s.local.busy() { "Busy" } else { "Idle" }),
            if s.local.busy() { m.warning } else { m.fg_muted },
        ))
        .child(kv_row(
            "History commits",
            &format!(
                "{} loaded · {} stats cached{}",
                s.commits.len(),
                s.local.stats_cached_count(),
                s.local
                    .stats_in_flight()
                    .map(|n| format!(" · reading batch of {n}"))
                    .unwrap_or_default()
            ),
            m.fg,
        ));

    if let Some(loaded) = s.local.loaded_patch_sha() {
        let short = &loaded[..7.min(loaded.len())];
        state_card = state_card.child(kv_row("Loaded patch", short, m.fg_muted));
    }
    if let Some(sha) = &s.history_ui.open {
        let short = &sha[..7.min(sha.len())];
        let patch_state = if let Some(c) = s.commits.iter().find(|c| &c.sha == sha) {
            let expanded = c
                .files
                .iter()
                .filter(|f| !s.history_ui.collapsed.contains(&format!("{sha}:{}", f.path)))
                .count();
            let expanded_lines: usize = c
                .files
                .iter()
                .filter(|f| !s.history_ui.collapsed.contains(&format!("{sha}:{}", f.path)))
                .map(|f| f.unified.lines().count())
                .sum();
            format!(
                "{short} · {expanded}/{} files expanded · {expanded_lines} lines",
                c.files.len()
            )
        } else {
            format!("{short} (not in commits list)")
        };
        state_card = state_card.child(kv_row("Open commit", &patch_state, m.primary));
    } else {
        state_card = state_card.child(kv_row("Open commit", "None (list view)", m.fg_muted));
    }

    if let Some(live) = &s.github.live {
        let pr_desc = match live.selected {
            Some(n) => {
                let fc = live.prs.iter().find(|p| p.number == n).map_or(0, |p| p.files.len());
                format!("#{n} · {:?} · {fc} files", s.prs_ui.tab)
            }
            None => "None".into(),
        };
        state_card = state_card
            .child(kv_row("GitHub inbox", &format!("{} ({} PRs)", live.repo.name, live.prs.len()), m.fg))
            .child(kv_row("Selected PR", &pr_desc, m.fg))
            .child(kv_row(
                "GitHub worker",
                s.github.progress.unwrap_or(if s.github.busy() { "Busy" } else { "Idle" }),
                if s.github.busy() { m.warning } else { m.fg_muted },
            ));
    }

    // Diff cache card.
    let cache = diff::model::cache_info();
    let cl = &snap.cache_lifetime;
    let cache_card = card("Diff & syntax cache", Some("views/diff/model.rs + syntax.rs"))
        .child(kv_row(
            "In memory now",
            &format!(
                "{} parsed files · {} hunks · {} syntax highlighted",
                cache.entries, cache.total_hunks, cache.syntax_built
            ),
            m.fg,
        ))
        .child(kv_row(
            "Lifetime parse",
            &format!(
                "{} hits / {} misses · {} total ({} max)",
                cl.parse_hits,
                cl.parse_misses,
                fmt_ms(cl.parse_total_ms),
                fmt_ms(cl.parse_max_ms)
            ),
            if cl.parse_max_ms >= SLOW_WARN_MS { m.warning } else { m.fg_muted },
        ))
        .child(kv_row(
            "Lifetime syntax",
            &format!(
                "{} hits / {} builds · {} total ({} max)",
                cl.syntax_hits,
                cl.syntax_builds,
                fmt_ms(cl.syntax_total_ms),
                fmt_ms(cl.syntax_max_ms)
            ),
            if cl.syntax_max_ms >= SLOW_WARN_MS { m.warning } else { m.fg_muted },
        ))
        .child(kv_row(
            "Cache wipes",
            &format!(
                "{} clears ({} evicted){}",
                cl.cache_clears,
                cl.cache_evicted_total,
                if cl.last_clear_reason.is_empty() {
                    String::new()
                } else {
                    format!(" · last: {}", cl.last_clear_reason)
                }
            ),
            if cl.cache_clears > 0 { m.warning } else { m.fg_muted },
        ));

    // Active files breakdown (open History commit -> else active PR -> else Changes).
    let files_card = active_files_card(s, snap);

    col()
        .w_full()
        .gap(12.0)
        .child(state_card)
        .child(cache_card)
        .child(files_card)
}

const SLOW_WARN_MS: f64 = 16.7;

fn active_files_card(s: &State, snap: &Snapshot) -> El {
    let m = colors();
    let (title, files, open_sha): (String, Vec<&crate::state::FileDiff>, Option<&str>) =
        if let Some(sha) = s.history_ui.open.as_deref()
            && let Some(c) = s.commits.iter().find(|c| c.sha == sha)
        {
            (
                format!("Open commit files ({})", c.files.len()),
                c.files.iter().collect(),
                Some(sha),
            )
        } else if let Some(live) = &s.github.live
            && let Some(n) = live.selected
            && let Some(pr) = live.prs.iter().find(|p| p.number == n)
        {
            (
                format!("PR #{n} files ({})", pr.files.len()),
                pr.files.iter().collect(),
                None,
            )
        } else if matches!(s.route, Route::PullRequests(_))
            && let Some(n) = s.selected_pr
            && let Some(pr) = s.pull_requests.iter().find(|p| p.number == n)
        {
            (
                format!("PR #{n} files ({})", pr.files.len()),
                pr.files.iter().collect(),
                None,
            )
        } else {
            (
                format!("Working-tree files ({})", s.changes.len()),
                s.changes.iter().map(|c| &c.diff).collect(),
                None,
            )
        };

    if files.is_empty() {
        return card(&title, Some("Open a commit in History or a PR to inspect its files"))
            .child(text("No files loaded on this screen.").font(ty::META).color(m.fg_muted));
    }

    let mut ranked: Vec<(&crate::state::FileDiff, usize, usize)> = files
        .into_iter()
        .map(|f| (f, f.unified.lines().count(), f.unified.len()))
        .collect();
    ranked.sort_by(|a, b| b.1.cmp(&a.1));

    let total_lines: usize = ranked.iter().map(|(_, l, _)| *l).sum();
    let total_bytes: usize = ranked.iter().map(|(_, _, b)| *b).sum();
    let mut c = card(
        &title,
        Some(&format!(
            "{total_lines} diff lines · {} · sorted heaviest first",
            profiler::fmt_bytes(total_bytes)
        )),
    );

    for (f, lines, bytes) in ranked.into_iter().take(40) {
        let (parsed_cached, syn_cached) = diff::model::cache_probe(f);
        let collapsed = open_sha
            .is_some_and(|sha| s.history_ui.collapsed.contains(&format!("{sha}:{}", f.path)));
        let last = snap.file_last_render.get(&f.path);
        let lang = diff::syntax::lang_for(&f.path).unwrap_or("plain");

        let mut tags = vec![
            format!("{lines}L"),
            profiler::fmt_bytes(bytes),
            lang.to_owned(),
            if collapsed { "collapsed".into() } else { "expanded".into() },
            if parsed_cached {
                if syn_cached { "parsed+syn".into() } else { "parsed".into() }
            } else {
                "cold".into()
            },
        ];
        if let Some(sample) = last
            && !sample.memoized
        {
            tags.push("unmemoized".into());
        }

        c = c.child(
            col()
                .w_full()
                .py(4.0)
                .gap(1.0)
                .border_sides([0.0, 0.0, 1.0, 0.0], m.border)
                .child(
                    row()
                        .w_full()
                        .gap(6.0)
                        .center_y()
                        .child(
                            text(f.path.clone())
                                .font(ty::META_MONO)
                                .color(m.fg)
                                .truncate_head()
                                .grow(1.0)
                                .shrink()
                                .min_w(0.0),
                        )
                        .children(last.map(|s| {
                            text(fmt_ms(s.render_ms))
                                .font(ty::COUNT)
                                .color(severity_color(s.render_ms))
                        })),
                )
                .child(
                    text(tags.join(" · "))
                        .font(ty::META)
                        .color(if last.is_some_and(|s| !s.memoized) && !collapsed {
                            m.warning
                        } else {
                            m.fg_muted
                        })
                        .truncate(),
                ),
        );
    }
    c
}

// ---------------------------------------------------------------------------
// Tab 4: Cumulative Hotspots

fn hotspots_tab(snap: &Snapshot) -> El {
    let m = colors();
    let mut out = col().w_full().gap(12.0);

    // 1. Rune stages ranked by peak ms.
    let mut stages_card = card("Rune stages (session peaks)", Some("Sorted by worst single frame"));
    let mut stages: Vec<_> = snap.stage_totals.iter().collect();
    stages.sort_by(|a, b| b.1.max_ms.total_cmp(&a.1.max_ms));
    let stage_peak = stages.first().map_or(1.0, |(_, st)| st.max_ms.max(1.0));
    if stages.is_empty() {
        stages_card = stages_card.child(text("No stage timings recorded yet.").font(ty::META).color(m.fg_muted));
    } else {
        for (name, st) in stages {
            let avg = if st.count > 0 { st.total_ms / st.count as f64 } else { 0.0 };
            stages_card = stages_card.child(
                col()
                    .w_full()
                    .gap(2.0)
                    .child(timing_bar(name, st.max_ms, stage_peak, severity_color(st.max_ms)))
                    .child(
                        text(format!(
                            "avg {} · total {} · {} frames",
                            fmt_ms(avg),
                            fmt_ms(st.total_ms),
                            st.count
                        ))
                        .font(ty::META)
                        .color(m.fg_faint),
                    ),
            );
        }
    }
    out = out.child(stages_card);

    // 2. Backend & worker calls ranked by peak ms.
    let mut io_card = card("Backend & worker calls", Some("Git, SSH, and GitHub operations"));
    let mut calls: Vec<_> = snap.backend_stats.iter().collect();
    calls.sort_by(|a, b| b.1.max_ms.total_cmp(&a.1.max_ms));
    if calls.is_empty() {
        io_card = io_card.child(text("No backend or worker calls recorded yet.").font(ty::META).color(m.fg_muted));
    } else {
        for (name, st) in calls.into_iter().take(12) {
            io_card = io_card.child(
                col()
                    .w_full()
                    .py(4.0)
                    .gap(1.0)
                    .border_sides([0.0, 0.0, 1.0, 0.0], m.border)
                    .child(
                        row()
                            .w_full()
                            .gap(6.0)
                            .center_y()
                            .child(
                                text(name.clone())
                                    .font(ty::META_MONO)
                                    .color(m.fg)
                                    .truncate()
                                    .grow(1.0)
                                    .shrink()
                                    .min_w(0.0),
                            )
                            .child(text(format!("×{}", st.count)).font(ty::META).color(m.fg_faint))
                            .child(text(fmt_ms(st.max_ms)).font(ty::COUNT).color(severity_color(st.max_ms))),
                    )
                    .children((!st.last_detail.is_empty()).then(|| {
                        text(st.last_detail.clone()).font(ty::META).color(m.fg_muted).truncate()
                    })),
            );
        }
    }
    out = out.child(io_card);

    // 3. Poll subsystems ranked by total ms.
    let mut poll_card = card("Poll loop subsystems", Some("Runs per frame and state mutations"));
    let mut polls: Vec<_> = snap.poll_stats.iter().collect();
    polls.sort_by(|a, b| b.1.total_ms.total_cmp(&a.1.total_ms));
    if polls.is_empty() {
        poll_card = poll_card.child(text("No poll ticks recorded yet.").font(ty::META).color(m.fg_muted));
    } else {
        for (name, st) in polls.into_iter().take(12) {
            poll_card = poll_card.child(
                row()
                    .w_full()
                    .py(3.0)
                    .gap(6.0)
                    .center_y()
                    .child(
                        text((*name).to_owned())
                            .font(ty::META_MONO)
                            .color(m.fg)
                            .truncate()
                            .grow(1.0)
                            .shrink()
                            .min_w(0.0),
                    )
                    .child(
                        text(format!("{} changed / {}", st.changed, st.count))
                            .font(ty::META)
                            .color(m.fg_muted),
                    )
                    .child(
                        text(format!("max {}", fmt_ms(st.max_ms)))
                            .font(ty::COUNT)
                            .color(severity_color(st.max_ms)),
                    ),
            );
        }
    }
    out.child(poll_card)
}

// ---------------------------------------------------------------------------
// Small UI atoms (theme-token only, zero hardcoded colours)

fn card(title: &str, subtitle: Option<&str>) -> El {
    let m = colors();
    let mut c = col()
        .w_full()
        .padding(10.0)
        .gap(6.0)
        .radius(size::RADIUS_LG)
        .fill(m.surface)
        .border(1.0, m.border)
        .child(text(title.to_owned()).font(ty::LABEL_SEMIBOLD).color(m.fg).truncate());
    if let Some(sub) = subtitle {
        c = c.child(text(sub.to_owned()).font(ty::META).color(m.fg_muted).wrap());
    }
    c
}

fn muted_card(message: &str) -> El {
    let m = colors();
    col()
        .w_full()
        .padding(12.0)
        .radius(size::RADIUS_LG)
        .fill(m.surface)
        .border(1.0, m.border)
        .child(text(message.to_owned()).font(ty::LABEL).color(m.fg_muted).wrap())
}

fn kpi(label: &str, value: &str, value_color: Color) -> El {
    let m = colors();
    col()
        .grow(1.0)
        .min_w(0.0)
        .px(8.0)
        .py(6.0)
        .gap(2.0)
        .radius(size::RADIUS_MD)
        .fill(m.surface)
        .border(1.0, m.border)
        .child(text(label.to_uppercase()).font(ty::EYEBROW).color(m.fg_faint).truncate())
        .child(text(value.to_owned()).font(ty::COUNT).color(value_color).truncate())
}

fn kv_row(label: &str, value: &str, value_color: Color) -> El {
    let m = colors();
    row()
        .w_full()
        .gap(8.0)
        .items_start()
        .child(text(label.to_owned()).font(ty::META).color(m.fg_muted).w(96.0).shrink())
        .child(
            text(value.to_owned())
                .font(ty::META_MONO)
                .color(value_color)
                .wrap()
                .grow(1.0)
                .shrink()
                .min_w(0.0),
        )
}

fn badge_kv(label: &str, value: &str, color: Color) -> El {
    let m = colors();
    row()
        .px(6.0)
        .py(3.0)
        .gap(4.0)
        .center_y()
        .radius(size::RADIUS_SM)
        .fill(m.bg)
        .border(1.0, m.border)
        .child(text(format!("{label}:")).font(ty::META).color(m.fg_faint))
        .child(text(value.to_owned()).font(ty::META_MONO).color(color))
}

fn pill_tag(label: &str, color: Color) -> El {
    let m = colors();
    row()
        .h(16.0)
        .px(4.0)
        .center_y()
        .radius(size::RADIUS_SM)
        .border(1.0, tint(m.surface, color, 0.4))
        .child(text(label.to_owned()).font(ty::META).color(color))
}

fn timing_bar(label: &str, ms: f64, denom: f64, color: Color) -> El {
    let m = colors();
    let frac = (ms / denom.max(0.01)).clamp(0.02, 1.0) as f32;
    let bar_fill = if color == m.fg { tint(m.bg, m.primary, 0.55) } else { color };
    col()
        .w_full()
        .gap(2.0)
        .child(
            row()
                .w_full()
                .gap(6.0)
                .center_y()
                .child(
                    text(label.to_owned())
                        .font(ty::META)
                        .color(m.fg)
                        .truncate()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0),
                )
                .child(text(fmt_ms(ms)).font(ty::COUNT).color(color)),
        )
        .child(
            row()
                .w_full()
                .h(4.0)
                .radius(2.0)
                .fill(m.bg)
                .child(el().w_frac(frac).h_full().radius(2.0).fill(bar_fill)),
        )
}

fn severity_color(ms: f64) -> Color {
    let m = colors();
    if ms >= profiler::FREEZE_MS {
        m.danger
    } else if ms >= profiler::SLOW_MS {
        m.warning
    } else {
        m.fg
    }
}

fn fmt_ms(ms: f64) -> String {
    if ms >= 1000.0 {
        format!("{:.2}s", ms / 1000.0)
    } else if ms >= 10.0 {
        format!("{ms:.1}ms")
    } else {
        format!("{ms:.2}ms")
    }
}

fn fmt_sec(ms: f64) -> String {
    format!("+{:.2}s", ms / 1000.0)
}
