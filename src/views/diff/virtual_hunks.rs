//! Virtualized diff body (`hunks_virtual_with`) backed by Rune's `El::virtual_rows`.
//!
//! Splits a file's diff into chunks (at most `CHUNK_LINES` lines per chunk, plus
//! hunk headers, gap expanders, and any open line-comment composer). Only chunks intersecting
//! the nearest ancestor `.scroll(..)` viewport (+ overscan) are built, laid out, syntax-
//! highlighted, or painted. Offscreen files in a large commit or PR mount zero line elements.

use std::borrow::Cow;
use std::rc::Rc;

use rune::{El, GrowthSpec, col, row, text};
use rune_kit::diff::{LineKind, SplitRow};

use super::model::{self, LineView, Parsed, Seg};
use super::{
    Comments, DiffMode, NUM_W, SIGN_W, SelCx, anchor_of, expander, h_scroll, half, hunk_header,
    line_h, revealed, syntax, unified_row,
};
use crate::guide::Side;
use crate::state::{FileDiff, State};
use crate::theme::{colors, ty};

/// Maximum diff lines per virtual chunk. Keeps each horizontal `h_scroll` run small while
/// keeping total virtual chunk count tiny (~30 chunks for a 700-line file).
const CHUNK_LINES: usize = 24;

pub(super) struct Chunk {
    pub(super) key: String,
    pub(super) height: Option<f32>,
    pub(super) kind: ChunkKind,
}

pub(super) enum ChunkKind {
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
}

/// Virtualized variant of [`super::hunks_with`]. Requires an ancestor `.scroll(..)` viewport.
pub fn hunks_virtual_with(
    s: &State,
    key: &str,
    diff: &FileDiff,
    mode: DiffMode,
    comments: Option<Comments>,
    wrap: bool,
) -> El {
    let start = crate::profiler::is_recording().then(std::time::Instant::now);
    let m = colors();
    let p = model::parsed(diff);
    if p.hunks.is_empty() {
        if let Some(start) = start {
            let ms = start.elapsed().as_secs_f64() * 1000.0;
            let mode_str = match mode {
                DiffMode::Unified => "Unified",
                DiffMode::Split => "Split",
            };
            crate::profiler::record_diff_hunks(
                &diff.path,
                mode_str,
                0,
                0,
                ms,
                crate::profiler::is_in_diff_memo(),
            );
        }
        return col().key(key).w_full().min_w(0.0).fill(m.bg).child(
            row().w_full().h(40.0).px(16.0).items_center().child(
                text(if s.is_local() && !diff.unified.is_empty() {
                    diff.unified.clone()
                } else {
                    "No textual changes".into()
                })
                .font(ty::LABEL)
                .color(m.fg_muted),
            ),
        );
    }

    let lh = line_h();
    let open = comments.as_ref().and_then(|c| (c.open)(s));
    let has_composer = comments.as_ref().is_some_and(|c| c.composer.is_some());
    let composer_anchor = if has_composer {
        open.map(|(side, _, end)| (side, end))
    } else {
        None
    };

    let mut chunks = Vec::new();
    emit_chunks(key, &p, revealed(s, p.id), mode, lh, composer_anchor, |chunk| chunks.push(chunk));
    let chunks = Rc::new(chunks);
    let count = chunks.len();
    let version = (
        super::hunks_version(s, diff, mode),
        wrap,
        comments.is_some(),
        open.map(|(side, a, b)| (side == Side::Additions, a, b)),
        has_composer,
        s.diff_ui
            .drag
            .as_ref()
            .filter(|d| comments.as_ref().is_some_and(|c| c.scope == d.scope))
            .map(|d| (d.side == Side::Additions, d.range())),
    );

    let key_chunks = Rc::clone(&chunks);
    let height_chunks = Rc::clone(&chunks);
    let build_chunks_rc = Rc::clone(&chunks);
    let build_parsed = Rc::clone(&p);
    let comments_rc = comments.map(Rc::new);
    let root_key = key.to_owned();

    let out = col()
        .key(key)
        .w_full()
        .min_w(0.0)
        .fill(m.bg)
        .growth(GrowthSpec::default())
        .virtual_rows(
            count,
            lh * 12.0,
            move |_s: &State, i: usize| Cow::Owned(key_chunks[i].key.clone()),
            move |s: &State, i: usize| {
                let chunk = &build_chunks_rc[i];
                if wrap && let Some(body) = wrapped_chunk(&root_key, &build_parsed, &chunk.kind, mode) {
                    return body;
                }
                let body = build_chunk(
                    s, &root_key, &build_parsed, &chunk.key, &chunk.kind, mode, comments_rc.as_deref(),
                );
                // Preserve the composer's own key when virtual_rows assigns the row key.
                // In the multi-file stream the card already provides this wrapper.
                if matches!(chunk.kind, ChunkKind::Composer) {
                    col().w_full().min_w(0.0).child(body)
                } else {
                    body
                }
            },
        )
        .virtual_row_heights(move |_s: &State, i: usize| {
            let chunk = &height_chunks[i];
            // Rune measures wrapped chunks at the viewport width. Only headers stay fixed.
            match chunk.kind {
                ChunkKind::Header { .. } | ChunkKind::Sep { .. } => chunk.height,
                _ if wrap => None,
                _ => chunk.height,
            }
        })
        .virtual_rows_version(version)
        .virtual_overscan(1.25, 0.45);

    if let Some(start) = start {
        let ms = start.elapsed().as_secs_f64() * 1000.0;
        let mode_str = match mode {
            DiffMode::Unified => "Unified",
            DiffMode::Split => "Split",
        };
        crate::profiler::record_diff_hunks(
            &diff.path,
            mode_str,
            count,
            p.hunks.len(),
            ms,
            crate::profiler::is_in_diff_memo(),
        );
    }
    out
}

/// Emit into either a single-file list or the flat stream without an intermediate list.
pub(super) fn emit_chunks(
    key: &str,
    p: &Parsed,
    rev: &[model::Revealed],
    mode: DiffMode,
    lh: f32,
    composer_anchor: Option<(Side, u32)>,
    mut emit: impl FnMut(Chunk),
) {
    let mut composer_placed = false;
    let mut piece = 0usize;

    let mut ctx_gap: Option<usize> = None;
    let mut ctx_lines: Vec<u32> = Vec::new();
    let flush_ctx = |emit: &mut dyn FnMut(Chunk), ctx_gap: &mut Option<usize>, ctx_lines: &mut Vec<u32>, piece: &mut usize| {
        if let Some(gap) = ctx_gap.take()
            && !ctx_lines.is_empty()
        {
            let lines = std::mem::take(ctx_lines);
            let h = lines.len() as f32 * lh;
            let k = format!("{key}/p{}/x{gap}_{}", *piece, lines[0]);
            *piece += 1;
            emit(Chunk {
                key: k,
                height: Some(h),
                kind: ChunkKind::CtxRun { gap, lines },
            });
        }
    };

    for (si, seg) in model::segments(p, rev).into_iter().enumerate() {
        let first = si == 0;
        match seg {
            Seg::Header(h) => {
                flush_ctx(&mut emit, &mut ctx_gap, &mut ctx_lines, &mut piece);
                emit(Chunk {
                    key: format!("{key}/h{h}"),
                    height: Some(lh + 6.0),
                    kind: ChunkKind::Header { hunk: h, first },
                });
            }
            Seg::Sep { gap, hidden, up, down, hunk } => {
                flush_ctx(&mut emit, &mut ctx_gap, &mut ctx_lines, &mut piece);
                emit(Chunk {
                    key: format!("{key}/gap{gap}"),
                    height: Some(lh + 6.0),
                    kind: ChunkKind::Sep { gap, hidden, up, down, hunk, first },
                });
            }
            Seg::Ctx(l) => {
                let new_num = l.new.unwrap_or(0);
                // Find which gap owns `new_num`.
                let gap = p
                    .gaps
                    .iter()
                    .position(|g| new_num >= g.new && new_num < g.new + g.len)
                    .unwrap_or(0);
                if ctx_gap.is_some_and(|g| g != gap) || ctx_lines.len() >= CHUNK_LINES {
                    flush_ctx(&mut emit, &mut ctx_gap, &mut ctx_lines, &mut piece);
                }
                ctx_gap = Some(gap);
                ctx_lines.push(new_num);
                if !composer_placed && composer_anchor.is_some() && anchor_of(&l) == composer_anchor {
                    flush_ctx(&mut emit, &mut ctx_gap, &mut ctx_lines, &mut piece);
                    emit(Chunk {
                        key: format!("{key}/composer"),
                        height: None,
                        kind: ChunkKind::Composer,
                    });
                    composer_placed = true;
                }
            }
            Seg::Hunk(h) => {
                flush_ctx(&mut emit, &mut ctx_gap, &mut ctx_lines, &mut piece);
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
                            emit(Chunk {
                                key: k,
                                height: Some((end - start) as f32 * lh),
                                kind: ChunkKind::UnifiedSlice { hunk: h, start, end },
                            });
                            if hit_composer {
                                emit(Chunk {
                                    key: format!("{key}/composer"),
                                    height: None,
                                    kind: ChunkKind::Composer,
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
                            emit(Chunk {
                                key: k,
                                height: Some(slice.len() as f32 * lh),
                                kind: ChunkKind::SplitSlice {
                                    hunk: h,
                                    rows: slice,
                                    start_row: start,
                                },
                            });
                            if hit_composer {
                                emit(Chunk {
                                    key: format!("{key}/composer"),
                                    height: None,
                                    kind: ChunkKind::Composer,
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
    flush_ctx(&mut emit, &mut ctx_gap, &mut ctx_lines, &mut piece);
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

pub(super) fn build_chunk(
    s: &State,
    root_key: &str,
    p: &Parsed,
    key: &str,
    kind: &ChunkKind,
    mode: DiffMode,
    comments: Option<&Comments>,
) -> El {
    let m = colors();
    let gutter_w = match mode {
        DiffMode::Unified => NUM_W * 2.0 + SIGN_W,
        DiffMode::Split => NUM_W + SIGN_W,
    };
    let open = comments.and_then(|c| (c.open)(s));
    let sel = comments.map(|c| SelCx { s, c, open });

    match kind {
        ChunkKind::Header { hunk, first } => {
            hunk_header(key, &p.hunks[*hunk].header(), *first)
        }
        ChunkKind::Sep { gap, hidden, up, down, hunk, first } => {
            let header = hunk.map(|h| p.hunks[h].header());
            expander(
                key,
                p,
                *gap,
                *hidden,
                (*up, *down),
                header,
                line_h() + 6.0,
                m.pane,
                *first,
                gutter_w,
            )
        }
        ChunkKind::Composer => comments
            .and_then(|c| c.composer.as_ref())
            .map(|build| build(s))
            .unwrap_or_else(rune::el),
        ChunkKind::CtxRun { gap, lines } => {
            // Syntax highlighting runs lazily ONLY for chunks that actually mount.
            let syn = syntax::of(p);
            match mode {
                DiffMode::Unified => {
                    let els: Vec<El> = lines
                        .iter()
                        .filter_map(|&new_num| {
                            let l = p.gap_line(*gap, new_num)?;
                            Some(unified_row(&format!("{root_key}/x{new_num}"), &l, syn, sel))
                        })
                        .collect();
                    h_scroll(key, col().key("lines").w_full().children(els)).w_full()
                }
                DiffMode::Split => {
                    let mut old_els = Vec::with_capacity(lines.len());
                    let mut new_els = Vec::with_capacity(lines.len());
                    for &new_num in lines {
                        if let Some(l) = p.gap_line(*gap, new_num) {
                            let k = format!("{root_key}/x{new_num}");
                            old_els.push(half(&format!("{k}/old"), Some(&l), true, syn, sel));
                            new_els.push(half(&format!("{k}/new"), Some(&l), false, syn, sel));
                        }
                    }
                    split_viewport(key, old_els, new_els)
                }
            }
        }
        ChunkKind::UnifiedSlice { hunk, start, end } => {
            let syn = syntax::of(p);
            let h = &p.hunks[*hunk];
            let hk = format!("{root_key}/h{hunk}");
            let els: Vec<El> = (*start..*end)
                .map(|li| {
                    let l = LineView::from(&h.lines[li]);
                    unified_row(&format!("{hk}/l{li}"), &l, syn, sel)
                })
                .collect();
            h_scroll(key, col().key("lines").w_full().children(els)).w_full()
        }
        ChunkKind::SplitSlice { hunk, rows, start_row } => {
            let syn = syntax::of(p);
            let h = &p.hunks[*hunk];
            let hk = format!("{root_key}/h{hunk}");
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
            split_viewport(key, old_els, new_els)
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

/// Changes wraps code while retaining shared headers, gap controls and chunk boundaries.
fn wrapped_chunk(root_key: &str, p: &Parsed, kind: &ChunkKind, mode: DiffMode) -> Option<El> {
    Some(match kind {
        ChunkKind::CtxRun { gap, lines } => {
            let syn = syntax::of(p);
            col().w_full().min_w(0.0).children(lines.iter().filter_map(|&n| {
                let l = p.gap_line(*gap, n)?;
                let key = format!("{root_key}/x{n}");
                Some(match mode {
                    DiffMode::Unified => wrapped_line(&key, Some(&l), None, syn),
                    DiffMode::Split => wrapped_pair(&key, Some(&l), Some(&l), syn),
                })
            }))
        }
        ChunkKind::UnifiedSlice { hunk, start, end } => {
            let syn = syntax::of(p);
            col().w_full().min_w(0.0).children((*start..*end).map(|i| {
                let l = LineView::from(&p.hunks[*hunk].lines[i]);
                wrapped_line(&format!("{root_key}/h{hunk}/l{i}"), Some(&l), None, syn)
            }))
        }
        ChunkKind::SplitSlice { hunk, rows, start_row } => {
            let syn = syntax::of(p);
            col().w_full().min_w(0.0).children(rows.iter().enumerate().map(|(offset, &r)| {
                let (old, new) = split_pair_lines(&p.hunks[*hunk], r);
                wrapped_pair(
                    &format!("{root_key}/h{hunk}/r{}", start_row + offset),
                    old.map(LineView::from).as_ref(),
                    new.map(LineView::from).as_ref(),
                    syn,
                )
            }))
        }
        ChunkKind::Header { .. } | ChunkKind::Sep { .. } | ChunkKind::Composer => return None,
    })
}

/// Both sides stretch to the taller line, keeping the next pair aligned.
fn wrapped_pair(key: &str, old: Option<&LineView>, new: Option<&LineView>, syn: Option<&syntax::FileSyntax>) -> El {
    row()
        .key(key)
        .w_full()
        .min_w(0.0)
        .items_stretch()
        .child(wrapped_line(&format!("{key}/old"), old, Some(Side::Deletions), syn)
            .border_sides([0.0, 1.0, 0.0, 0.0], colors().border))
        .child(wrapped_line(&format!("{key}/new"), new, Some(Side::Additions), syn))
}

fn wrapped_line(key: &str, line: Option<&LineView>, side: Option<Side>, syn: Option<&syntax::FileSyntax>) -> El {
    let base = row().key(key).min_w(0.0).min_h(line_h()).items_start();
    let base = if side.is_some() { base.w_frac(0.5) } else { base.w_full() };
    let Some(l) = line else { return base.fill(colors().pane) };
    let t = super::tint(l.kind);
    let numbers = [l.old, l.new];
    let gutter = match side {
        Some(Side::Deletions) => &numbers[..1],
        Some(Side::Additions) => &numbers[1..],
        None => &numbers[..],
    };
    let code = super::code_text(l, t.as_ref(), syn, super::mono())
        .wrap_anywhere()
        .selectable(true)
        .w_full()
        .min_w(0.0);
    let line = base
        .child(super::gutter(l, gutter, t.as_ref(), None))
        .child(super::sign(l.kind, t.as_ref()))
        .child(col().grow(1.0).min_w(0.0).pr(16.0).child(code));
    super::row_fill(line, l, t.as_ref(), None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn composer_splits_the_second_chunk_after_its_anchor_in_both_modes() {
        let patch = format!("@@ -0,0 +1,30 @@\n{}", "+added\n".repeat(30));
        let parsed = model::parsed(&FileDiff::new("file.txt", &patch));
        for mode in [DiffMode::Unified, DiffMode::Split] {
            let mut body = Vec::new();
            emit_chunks("file", &parsed, &[], mode, 10.0, Some((Side::Additions, 26)), |chunk| {
                match chunk.kind {
                    ChunkKind::Header { .. } => return,
                    ChunkKind::Composer => assert_eq!(chunk.key, "file/composer"),
                    _ => {}
                }
                body.push(chunk.height);
            });
            assert_eq!(body, [Some(240.0), Some(20.0), None, Some(40.0)]);
        }
    }
}
