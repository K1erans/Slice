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
use rune_kit::diff::{LineKind, SplitRow};

use super::model::{self, LineView, Parsed, Seg};
use super::{
    Comments, DiffMode, NUM_W, SIGN_W, SelCx, anchor_of, expander, h_scroll, half, hunk_header,
    line_h, path_label, revealed, stats, syntax, unified_row,
};
use crate::guide::Side;
use crate::icons;
use crate::state::{FileDiff, State};
use crate::theme::{colors, size, ty};
use crate::ui;

const CHUNK_LINES: usize = 24;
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
    adds: usize,
    dels: usize,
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
    Header {
        hunk: usize,
        first: bool,
    },
    Sep {
        gap: usize,
        hidden: u32,
        up: bool,
        down: bool,
        hunk: Option<usize>,
        first: bool,
    },
    CtxRun {
        gap: usize,
        lines: Vec<u32>,
    },
    UnifiedSlice {
        hunk: usize,
        start: usize,
        end: usize,
    },
    SplitSlice {
        hunk: usize,
        rows: Vec<SplitRow>,
        start_row: usize,
    },
    Composer,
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
        file_ids.push((parsed.id, f.open, f.comments.is_some()));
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
                push_file_chunks(
                    &mut items,
                    fi,
                    &f.body_key,
                    &parsed,
                    rev,
                    mode,
                    lh,
                    composer_anchor,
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
            adds: f.diff.additions(),
            dels: f.diff.deletions(),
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

#[allow(clippy::too_many_arguments)]
fn push_file_chunks(
    items: &mut Vec<StreamItem>,
    fi: usize,
    key: &str,
    p: &Parsed,
    rev: &[model::Revealed],
    mode: DiffMode,
    lh: f32,
    composer_anchor: Option<(Side, u32)>,
) {
    let mut composer_placed = false;
    let mut piece = 0usize;
    let mut ctx_gap: Option<usize> = None;
    let mut ctx_lines: Vec<u32> = Vec::new();

    let flush_ctx = |items: &mut Vec<StreamItem>, ctx_gap: &mut Option<usize>, ctx_lines: &mut Vec<u32>, piece: &mut usize| {
        if let Some(gap) = ctx_gap.take()
            && !ctx_lines.is_empty()
        {
            let lines = std::mem::take(ctx_lines);
            let h = lines.len() as f32 * lh;
            let k = format!("{key}/p{}/x{gap}_{}", *piece, lines[0]);
            *piece += 1;
            items.push(StreamItem {
                key: k,
                height: Some(h),
                file: fi,
                kind: ItemKind::CtxRun { gap, lines },
            });
        }
    };

    for (si, seg) in model::segments(p, rev).into_iter().enumerate() {
        let first = si == 0;
        match seg {
            Seg::Header(h) => {
                flush_ctx(items, &mut ctx_gap, &mut ctx_lines, &mut piece);
                items.push(StreamItem {
                    key: format!("{key}/h{h}"),
                    height: Some(lh + 6.0),
                    file: fi,
                    kind: ItemKind::Header { hunk: h, first },
                });
            }
            Seg::Sep { gap, hidden, up, down, hunk } => {
                flush_ctx(items, &mut ctx_gap, &mut ctx_lines, &mut piece);
                items.push(StreamItem {
                    key: format!("{key}/gap{gap}"),
                    height: Some(lh + 6.0),
                    file: fi,
                    kind: ItemKind::Sep { gap, hidden, up, down, hunk, first },
                });
            }
            Seg::Ctx(l) => {
                let new_num = l.new.unwrap_or(0);
                let gap = p
                    .gaps
                    .iter()
                    .position(|g| new_num >= g.new && new_num < g.new + g.len)
                    .unwrap_or(0);
                if ctx_gap.is_some_and(|g| g != gap) || ctx_lines.len() >= CHUNK_LINES {
                    flush_ctx(items, &mut ctx_gap, &mut ctx_lines, &mut piece);
                }
                ctx_gap = Some(gap);
                ctx_lines.push(new_num);
                if !composer_placed && composer_anchor.is_some() && anchor_of(&l) == composer_anchor {
                    flush_ctx(items, &mut ctx_gap, &mut ctx_lines, &mut piece);
                    items.push(StreamItem {
                        key: format!("{key}/composer"),
                        height: None,
                        file: fi,
                        kind: ItemKind::Composer,
                    });
                    composer_placed = true;
                }
            }
            Seg::Hunk(h) => {
                flush_ctx(items, &mut ctx_gap, &mut ctx_lines, &mut piece);
                let hunk = &p.hunks[h];
                match mode {
                    DiffMode::Unified => {
                        let mut start = 0usize;
                        while start < hunk.lines.len() {
                            let max_end = (start + CHUNK_LINES).min(hunk.lines.len());
                            let mut end = max_end;
                            let mut hit_composer = false;
                            if !composer_placed && let Some(anchor) = composer_anchor {
                                for li in start..max_end {
                                    if anchor_of(&LineView::from(&hunk.lines[li])) == Some(anchor) {
                                        end = li + 1;
                                        hit_composer = true;
                                        break;
                                    }
                                }
                            }
                            let k = format!("{key}/p{}/h{h}/u{start}", piece);
                            piece += 1;
                            items.push(StreamItem {
                                key: k,
                                height: Some((end - start) as f32 * lh),
                                file: fi,
                                kind: ItemKind::UnifiedSlice { hunk: h, start, end },
                            });
                            if hit_composer {
                                items.push(StreamItem {
                                    key: format!("{key}/composer"),
                                    height: None,
                                    file: fi,
                                    kind: ItemKind::Composer,
                                });
                                composer_placed = true;
                            }
                            start = end;
                        }
                    }
                    DiffMode::Split => {
                        let all_rows: Vec<SplitRow> = hunk.split_rows().collect();
                        let mut start = 0usize;
                        while start < all_rows.len() {
                            let max_end = (start + CHUNK_LINES).min(all_rows.len());
                            let mut end = max_end;
                            let mut hit_composer = false;
                            if !composer_placed && let Some(anchor) = composer_anchor {
                                for (offset, r) in all_rows[start..max_end].iter().enumerate() {
                                    let (old, new) = split_pair_lines(hunk, *r);
                                    if old.and_then(|l| anchor_of(&LineView::from(l))) == Some(anchor)
                                        || new.and_then(|l| anchor_of(&LineView::from(l))) == Some(anchor)
                                    {
                                        end = start + offset + 1;
                                        hit_composer = true;
                                        break;
                                    }
                                }
                            }
                            let slice = all_rows[start..end].to_vec();
                            let k = format!("{key}/p{}/h{h}/s{start}", piece);
                            piece += 1;
                            items.push(StreamItem {
                                key: k,
                                height: Some(slice.len() as f32 * lh),
                                file: fi,
                                kind: ItemKind::SplitSlice {
                                    hunk: h,
                                    rows: slice,
                                    start_row: start,
                                },
                            });
                            if hit_composer {
                                items.push(StreamItem {
                                    key: format!("{key}/composer"),
                                    height: None,
                                    file: fi,
                                    kind: ItemKind::Composer,
                                });
                                composer_placed = true;
                            }
                            start = end;
                        }
                    }
                }
            }
        }
    }
    flush_ctx(items, &mut ctx_gap, &mut ctx_lines, &mut piece);
}

fn split_pair_lines(
    hunk: &rune_kit::diff::Hunk,
    r: SplitRow,
) -> (Option<&rune_kit::diff::Line>, Option<&rune_kit::diff::Line>) {
    match r {
        SplitRow::Pair { del, add } => (Some(&hunk.lines[del]), Some(&hunk.lines[add])),
        SplitRow::Line(i) => {
            let l = &hunk.lines[i];
            match l.kind {
                LineKind::Context => (Some(l), Some(l)),
                LineKind::Removed => (Some(l), None),
                LineKind::Added => (None, Some(l)),
            }
        }
    }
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
    let p = &f.parsed;
    let gutter_w = match mode {
        DiffMode::Unified => NUM_W * 2.0 + SIGN_W,
        DiffMode::Split => NUM_W + SIGN_W,
    };
    let open = f.comments.as_ref().and_then(|c| (c.open)(s));
    let sel = f.comments.as_ref().map(|c| SelCx { s, c, open });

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
                .child(stats(f.adds, f.dels));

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
        ItemKind::Header { hunk, first } => {
            card_body_wrap(hunk_header(&item.key, &p.hunks[*hunk].header(), *first))
        }
        ItemKind::Sep { gap, hidden, up, down, hunk, first } => {
            let header = hunk.map(|h| p.hunks[h].header());
            card_body_wrap(expander(
                &item.key,
                p,
                *gap,
                *hidden,
                (*up, *down),
                header,
                line_h() + 6.0,
                m.pane,
                *first,
                gutter_w,
            ))
        }
        ItemKind::Composer => {
            let body = f
                .comments
                .as_ref()
                .and_then(|c| c.composer.as_ref())
                .map(|build| build(s))
                .unwrap_or_else(el);
            card_body_wrap(body)
        }
        ItemKind::CtxRun { gap, lines } => {
            let start = crate::profiler::is_recording().then(std::time::Instant::now);
            let syn = syntax::of(p);
            let inner = match mode {
                DiffMode::Unified => {
                    let els: Vec<El> = lines
                        .iter()
                        .filter_map(|&new_num| {
                            let l = p.gap_line(*gap, new_num)?;
                            Some(unified_row(&format!("{}/x{new_num}", f.body_key), &l, syn, sel))
                        })
                        .collect();
                    h_scroll(&item.key, col().key("lines").w_full().children(els)).w_full()
                }
                DiffMode::Split => {
                    let mut old_els = Vec::with_capacity(lines.len());
                    let mut new_els = Vec::with_capacity(lines.len());
                    for &new_num in lines {
                        if let Some(l) = p.gap_line(*gap, new_num) {
                            let k = format!("{}/x{new_num}", f.body_key);
                            old_els.push(half(&format!("{k}/old"), Some(&l), true, syn, sel));
                            new_els.push(half(&format!("{k}/new"), Some(&l), false, syn, sel));
                        }
                    }
                    split_viewport(&item.key, old_els, new_els)
                }
            };
            let out = card_body_wrap(inner);
            if let Some(start) = start {
                let mode_str = match mode {
                    DiffMode::Unified => "Unified",
                    DiffMode::Split => "Split",
                };
                crate::profiler::record_diff_hunks(
                    &f.path,
                    mode_str,
                    lines.len(),
                    p.hunks.len(),
                    start.elapsed().as_secs_f64() * 1000.0,
                    true,
                );
            }
            out
        }
        ItemKind::UnifiedSlice { hunk, start, end } => {
            let t0 = crate::profiler::is_recording().then(std::time::Instant::now);
            let syn = syntax::of(p);
            let h = &p.hunks[*hunk];
            let hk = format!("{}/h{hunk}", f.body_key);
            let els: Vec<El> = (*start..*end)
                .map(|li| {
                    let l = LineView::from(&h.lines[li]);
                    unified_row(&format!("{hk}/l{li}"), &l, syn, sel)
                })
                .collect();
            let out = card_body_wrap(h_scroll(&item.key, col().key("lines").w_full().children(els)).w_full());
            if let Some(t0) = t0 {
                crate::profiler::record_diff_hunks(
                    &f.path,
                    "Unified",
                    end.saturating_sub(*start),
                    p.hunks.len(),
                    t0.elapsed().as_secs_f64() * 1000.0,
                    true,
                );
            }
            out
        }
        ItemKind::SplitSlice { hunk, rows, start_row } => {
            let t0 = crate::profiler::is_recording().then(std::time::Instant::now);
            let syn = syntax::of(p);
            let h = &p.hunks[*hunk];
            let hk = format!("{}/h{hunk}", f.body_key);
            let mut old_els = Vec::with_capacity(rows.len());
            let mut new_els = Vec::with_capacity(rows.len());
            for (offset, &r) in rows.iter().enumerate() {
                let ri = *start_row + offset;
                let (old, new) = split_pair_lines(h, r);
                let (old, new) = (old.map(LineView::from), new.map(LineView::from));
                let rk = format!("{hk}/r{ri}");
                old_els.push(half(&format!("{rk}/old"), old.as_ref(), true, syn, sel));
                new_els.push(half(&format!("{rk}/new"), new.as_ref(), false, syn, sel));
            }
            let out = card_body_wrap(split_viewport(&item.key, old_els, new_els));
            if let Some(t0) = t0 {
                crate::profiler::record_diff_hunks(
                    &f.path,
                    "Split",
                    rows.len(),
                    p.hunks.len(),
                    t0.elapsed().as_secs_f64() * 1000.0,
                    true,
                );
            }
            out
        }
    }
}

fn split_viewport(key: &str, old_els: Vec<El>, new_els: Vec<El>) -> El {
    let m = colors();
    row()
        .key(key.to_owned())
        .w_full()
        .min_w(0.0)
        .child(
            h_scroll(&format!("{key}/old"), col().key("lines").w_full().children(old_els))
                .w_frac(0.5)
                .border_sides([0.0, 1.0, 0.0, 0.0], m.border),
        )
        .child(
            h_scroll(&format!("{key}/new"), col().key("lines").w_full().children(new_els))
                .w_frac(0.5),
        )
}
