//! Flat multi-file virtualized diff stream backed by ONE `El::virtual_rows` list.
//!
//! Putting every file header, hunk header, gap expander, 24-line diff chunk, inline composer,
//! and card footer into a single flat virtual list guarantees that offscreen files mount
//! **zero** layout/text/scene nodes and run **zero** syntax highlighting until scrolled into
//! view — keeping 69-file / 23,000-line commits and PRs at ~1,000 mounted nodes (< 10 ms/frame).

use std::borrow::Cow;
use std::hash::{Hash, Hasher};
use std::rc::Rc;

use rune::{Cursor, El, GrowthSpec, Tx, col, el, row, spacer, text};
use super::model::{self, Parsed};
use super::virtual_hunks::{Chunk, ChunkKind, build_chunk, emit_chunks};
use super::{Comments, DiffMode, line_h, path_label, revealed, stats};
use crate::guide::Side;
use crate::icons;
use crate::state::{FileDiff, State};
use crate::theme::{colors, size, ty};
use crate::ui;

const CARD_HEADER_H: f32 = 38.0;
const CARD_GAP_H: f32 = 12.0;
const CARD_FOOTER_H: f32 = 4.0 + CARD_GAP_H;
const EMPTY_FILE_H: f32 = 40.0;

/// One file entry handed to [`stream`].
pub struct StreamFile<'a> {
    /// Key of the file's header / card row (so `Tx::scroll_into_view` jumps right to it).
    pub card_key: String,
    /// Prefix for this file's diff body row keys (e.g. `history/file/<id>/diff` or `prs/<n>/file/<i>/body`).
    pub body_key: String,
    pub diff: &'a FileDiff,
    /// Full line counts, absent while Git stats are loading for a limited preview.
    pub counts: Option<(usize, usize)>,
    /// Whether this file is currently expanded (`true`) or collapsed (`false`).
    pub open: bool,
    /// Optional click handler to toggle collapse/expand (History cards are collapsible; PR cards aren't).
    pub on_toggle: Option<Rc<dyn Fn(&mut State)>>,
    /// Optional line-comment configuration (used in Pull Requests -> Files).
    pub comments: Option<Comments>,
    /// Optional custom message when `diff.unified` is empty (e.g. GitHub omitted patch).
    pub empty_note: Option<String>,
}

struct FileData {
    card_key: String,
    body_key: String,
    path: String,
    counts: Option<(usize, usize)>,
    open: bool,
    on_toggle: Option<Rc<dyn Fn(&mut State)>>,
    comments: Option<Comments>,
    empty_text: String,
    parsed: Rc<Parsed>,
}

struct StreamItem {
    key: String,
    /// Known exact height, or `None` for dynamic-height rows (inline comment composer).
    height: Option<f32>,
    file: usize,
    kind: ItemKind,
}

enum ItemKind {
    FileHeader,
    EmptyBody,
    Body(ChunkKind),
    FileFooter,
}

/// Renders many files as ONE flat virtualized stream of rounded bordered cards inside a
/// vertical `.scroll(..)` viewport.
pub fn stream(
    s: &State,
    list_key: &str,
    files: Vec<StreamFile<'_>>,
    mode: DiffMode,
    pad_x: f32,
    pad_top: f32,
    pad_bottom: f32,
    version_extra: impl std::hash::Hash,
) -> El {
    crate::profiler::view_span("diff::stream_setup", || {
        stream_inner(s, list_key, files, mode, pad_x, pad_top, pad_bottom, version_extra)
    })
}

#[allow(clippy::too_many_arguments)]
fn stream_inner(
    s: &State,
    list_key: &str,
    files: Vec<StreamFile<'_>>,
    mode: DiffMode,
    pad_x: f32,
    pad_top: f32,
    pad_bottom: f32,
    version_extra: impl std::hash::Hash,
) -> El {
    let lh = line_h();

    let mut file_data = Vec::with_capacity(files.len());
    let mut items = Vec::with_capacity(files.len() * 8);
    let mut file_ids = Vec::with_capacity(files.len());
    let mut revealed_hasher = std::collections::hash_map::DefaultHasher::new();

    for (fi, f) in files.into_iter().enumerate() {
        let parsed = model::parsed(f.diff);
        let rev = revealed(s, parsed.id);
        parsed.id.hash(&mut revealed_hasher);
        rev.hash(&mut revealed_hasher);
        file_ids.push((parsed.id, f.open, f.comments.is_some(), f.counts));
        let empty_text = if let Some(note) = f.empty_note {
            note
        } else if s.is_local() && !f.diff.unified.is_empty() {
            f.diff.unified.clone()
        } else {
            "No textual changes".into()
        };
        let open_range = f.comments.as_ref().and_then(|c| (c.open)(s));
        let has_composer = f.comments.as_ref().is_some_and(|c| c.composer.is_some());
        let composer_anchor = if has_composer {
            open_range.map(|(side, _, end)| (side, end))
        } else {
            None
        };

        let header_h = if f.open { CARD_HEADER_H } else { CARD_HEADER_H + CARD_GAP_H };
        items.push(StreamItem {
            key: f.card_key.clone(),
            height: Some(header_h),
            file: fi,
            kind: ItemKind::FileHeader,
        });

        if f.open {
            if parsed.hunks.is_empty() {
                items.push(StreamItem {
                    key: format!("{}/empty", f.body_key),
                    height: Some(EMPTY_FILE_H),
                    file: fi,
                    kind: ItemKind::EmptyBody,
                });
            } else {
                emit_chunks(
                    &f.body_key,
                    &parsed,
                    rev,
                    mode,
                    lh,
                    composer_anchor,
                    |Chunk { key, height, kind }| items.push(StreamItem {
                        key,
                        height,
                        file: fi,
                        kind: ItemKind::Body(kind),
                    }),
                );
            }
            items.push(StreamItem {
                key: format!("{}/footer", f.card_key),
                height: Some(CARD_FOOTER_H),
                file: fi,
                kind: ItemKind::FileFooter,
            });
        }

        file_data.push(FileData {
            card_key: f.card_key,
            body_key: f.body_key,
            path: f.diff.path.clone(),
            counts: f.counts,
            open: f.open,
            on_toggle: f.on_toggle,
            comments: f.comments,
            empty_text,
            parsed,
        });
    }

    let count = items.len();
    let files_rc = Rc::new(file_data);
    let items_rc = Rc::new(items);
    let version = (
        file_ids,
        mode,
        crate::theme::generation(),
        super::display_key(),
        s.is_local(),
        revealed_hasher.finish(),
        s.diff_ui.drag.as_ref().map(|d| (d.scope.clone(), d.side == Side::Additions, d.range())),
        version_extra,
    );

    let key_items = Rc::clone(&items_rc);
    let height_items = Rc::clone(&items_rc);
    let build_items = Rc::clone(&items_rc);
    let build_files = Rc::clone(&files_rc);

    col()
        .key(list_key.to_owned())
        .w_full()
        .min_w(0.0)
        .px(pad_x)
        .pt(pad_top)
        .pb(pad_bottom)
        .growth(GrowthSpec::default())
        .virtual_rows(
            count,
            lh * 8.0,
            move |_s: &State, i: usize| Cow::Owned(key_items[i].key.clone()),
            move |s: &State, i: usize| build_item(s, &build_files, &build_items[i], mode),
        )
        .virtual_row_heights(move |_s: &State, i: usize| height_items[i].height)
        .virtual_rows_version(version)
        .virtual_overscan(0.75, 0.35)
}

fn card_body_wrap(content: El) -> El {
    let m = colors();
    col()
        .w_full()
        .min_w(0.0)
        .fill(m.bg)
        .border_sides([0.0, 1.0, 0.0, 1.0], m.border)
        .child(content)
}

fn build_item(s: &State, files: &[FileData], item: &StreamItem, mode: DiffMode) -> El {
    let m = colors();
    let f = &files[item.file];
    match &item.kind {
        ItemKind::FileHeader => {
            let mut bar = row()
                .w_full()
                .h(CARD_HEADER_H)
                .px(12.0)
                .gap(8.0)
                .center_y()
                .fill(m.surface)
                .radius(size::RADIUS_LG)
                .border_sides(
                    if f.open { [1.0, 1.0, 1.0, 1.0] } else { [1.0, 1.0, 1.0, 1.0] },
                    m.border,
                );
            if let Some(toggle) = &f.on_toggle {
                let chevron = if f.open { &icons::CHEVRON_DOWN } else { &icons::CHEVRON_RIGHT };
                let toggle = Rc::clone(toggle);
                bar = bar
                    .role("button")
                    .label(f.path.clone())
                    .expanded(f.open)
                    .cursor(Cursor::Pointer)
                    .hover_fill(m.hover)
                    .press_fill(m.muted)
                    .focusable(true)
                    .press_on_return()
                    .child(rune::icon(chevron, 14.0).color(m.fg_muted))
                    .on_press(move |s: &mut State, _tx: &mut Tx| toggle(s));
            }
            bar = bar
                .child(ui::icon(&icons::FILE, m.fg_muted))
                .child(path_label(&f.path).shrink().min_w(0.0).selectable(true))
                .child(spacer())
                .children(f.counts.map(|(adds, dels)| stats(adds, dels)));

            if f.open {
                col().key(f.card_key.clone()).w_full().min_w(0.0).child(bar)
            } else {
                col()
                    .key(f.card_key.clone())
                    .w_full()
                    .min_w(0.0)
                    .pb(CARD_GAP_H)
                    .child(bar)
            }
        }
        ItemKind::FileFooter => col()
            .key(item.key.clone())
            .w_full()
            .pb(CARD_GAP_H)
            .child(
                el()
                    .w_full()
                    .h(4.0)
                    .fill(m.bg)
                    .border_sides([0.0, 1.0, 1.0, 1.0], m.border),
            ),
        ItemKind::EmptyBody => card_body_wrap(
            row()
                .w_full()
                .h(EMPTY_FILE_H)
                .px(16.0)
                .items_center()
                .child(text(f.empty_text.clone()).font(ty::LABEL).color(m.fg_muted)),
        ),
        ItemKind::Body(kind) => {
            let start = crate::profiler::is_recording().then(std::time::Instant::now);
            let body = build_chunk(s, &f.body_key, &f.parsed, &item.key, kind, mode, f.comments.as_ref());
            let out = card_body_wrap(body);
            if let Some(start) = start {
                let lines = match kind {
                    ChunkKind::CtxRun { lines, .. } => lines.len(),
                    ChunkKind::UnifiedSlice { start, end, .. } => end - start,
                    ChunkKind::SplitSlice { rows, .. } => rows.len(),
                    _ => return out,
                };
                let mode_str = match mode {
                    DiffMode::Unified => "Unified",
                    DiffMode::Split => "Split",
                };
                crate::profiler::record_diff_hunks(
                    &f.path,
                    mode_str,
                    lines,
                    f.parsed.hunks.len(),
                    start.elapsed().as_secs_f64() * 1000.0,
                    true,
                );
            }
            out
        }
    }
}
