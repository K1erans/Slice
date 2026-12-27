//! File cards (GuideFileCard) and their diffs with line and range comments
//! (DiffRenderer in guided-review): hover a line number for "+", click it to
//! open the composer under that line, Shift-click or a second click to make it
//! a range. Saved comments sit under their last line, with edit and delete.
//!
//! The rows match `views/diff.rs` (mono 12/22, 48pt number gutters, +/- tints);
//! this renderer adds the comment gutter, the selection tint and the inline
//! annotations the shared one can't take. Long lines wrap (as the web's
//! DiffRenderer does), so nothing is cut off at the card edge.

use std::borrow::Cow;
use std::rc::Rc;

use rune::{Color, El, GrowthSpec, TextEdit, Tx, col, el, row, spacer, text};
use rune_kit::diff::{LineKind, SplitRow};
use rune_kit::{Badge, BadgeVariant, Button, ButtonVariant, ControlSize, Kit};

use super::Draft;
use super::comments::{ComposerSpec, comment_card as shared_comment_card, composer as shared_composer, context_tag};
use super::kinds::{self, FileKind};
use crate::views::review::whiteboard::atoms::{keyable, ring_color};
use crate::guide::{CarryDecision, CarryEntry, CarryStatus, LineComment, Severity, Side};
use crate::icons;
use crate::state::*;
use crate::theme::{colors, size, ty};
use crate::ui;
use crate::views::diff::model::{self, LineView, Seg};
use crate::views::diff::select::{self, Commit, LineHit};
use crate::views::diff::syntax::{self, FileSyntax};
use crate::views::diff::{self, Tint, anchor_of, path_label, stats, tint};
use crate::views::review::drafts::{self, LINE_COMPOSER, Which};
use crate::views::review::frame;

const LINE_H: f32 = 22.0;
const NUM_W: f32 = 48.0;
const SIGN_W: f32 = 22.0;

/// Where a line comment anchors: the side and that side's line number.
type Anchor = (Side, u32);

fn side_tag(side: Side) -> char {
    match side {
        Side::Additions => 'a',
        Side::Deletions => 'd',
    }
}

/// Key of the gutter that comments on `line` of file `fi` (`review/f0/a19`).
pub fn gutter_key(fi: usize, side: Side, line: u32) -> String {
    format!("review/f{fi}/{}{line}", side_tag(side))
}

/// Key of a file card (`review/file/0`).
pub fn file_key(fi: usize) -> String {
    format!("review/file/{fi}")
}

/// Whether the file card starts folded: generated files do (unless Settings
/// says not to), migrations never do.
pub fn default_folded(s: &State, f: &FileDiff) -> bool {
    s.settings.guide.fold_generated && kinds::is_generated(&f.path, &f.unified)
}

pub fn file_folded(s: &State, f: &FileDiff) -> bool {
    s.review_ui.chapters.file_folded.get(&f.path).copied().unwrap_or_else(|| default_folded(s, f))
}

pub fn toggle_file(s: &mut State, path: &str) {
    let Some(f) = s.review.as_ref().and_then(|r| r.file(path)).cloned() else { return };
    let folded = file_folded(s, &f);
    s.review_ui.chapters.file_folded.insert(path.to_owned(), !folded);
}

// ---------------------------------------------------------------------------
// Line comment actions

/// A press on a line number: opens the composer on that line, or, with Shift or
/// as the second click on a one-line draft in the same file, extends it to a range.
///
/// Either way the composer takes the keyboard and comes into view: it opens
/// under the line, which near the foot of the pane is below the fold.
pub fn press_line(s: &mut State, file: &str, side: Side, line: u32, shift: bool, tx: &mut Tx) {
    let ui = &mut s.review_ui.chapters;
    if let Some(d) = ui.draft.as_mut() {
        let same = d.file == file && d.side == side && d.editing.is_none();
        if same && (shift || d.start == d.end) && !(d.start == line && d.end == line) {
            d.start = d.start.min(line);
            d.end = d.end.max(line);
            show_composer(tx);
            return;
        }
    }
    // A composer open on another line closes: what it held is put aside,
    // and this line gets back what was put aside for it.
    drafts::keep(s, Which::Line);
    let ui = &mut s.review_ui.chapters;
    ui.draft = Some(Draft { file: file.to_owned(), side, start: line, end: line, editing: None });
    ui.draft_severity = Severity::default();
    let held = drafts::kept(s, Which::Line).unwrap_or_default();
    s.review_ui.chapters.draft_text = focused(TextEdit::new(held));
    show_composer(tx);
}

/// A composer's field, focused through its model (so a key typed before the
/// next frame already lands in it).
fn focused(mut t: TextEdit) -> TextEdit {
    t.focused = true;
    t
}

/// Focus the line composer and scroll it into view, buttons included.
fn show_composer(tx: &mut Tx) {
    tx.focus(format!("{LINE_COMPOSER}/input"), false);
    tx.scroll_into_view(LINE_COMPOSER);
}

pub fn cancel_draft(s: &mut State) {
    let ui = &mut s.review_ui.chapters;
    ui.draft = None;
    ui.draft_text = TextEdit::default();
}

/// Save the open composer: a new comment, or the edit of one.
pub fn save_draft(s: &mut State) {
    let body = s.review_ui.chapters.draft_text.text.trim().to_owned();
    if body.is_empty() {
        return;
    }
    let Some(d) = s.review_ui.chapters.draft.clone() else { return };
    let severity = s.review_ui.chapters.draft_severity;
    let id = super::next_id(s);
    let Some(r) = s.review.as_mut() else { return };
    match d.editing {
        Some(eid) => {
            if let Some(c) = r.line_comments.iter_mut().find(|c| c.id == eid) {
                c.text = body;
                c.severity = severity;
            }
        }
        None => r.line_comments.push(LineComment {
            id,
            file: d.file,
            side: d.side,
            start: d.start,
            end: d.end,
            text: body,
            severity,
            from_last_round: false,
        }),
    }
    cancel_draft(s);
}

pub fn edit_line_comment(s: &mut State, id: u64) {
    let Some(c) = s.review.as_ref().and_then(|r| r.line_comments.iter().find(|c| c.id == id)).cloned() else { return };
    drafts::keep(s, Which::Line);
    let ui = &mut s.review_ui.chapters;
    ui.draft = Some(Draft { file: c.file, side: c.side, start: c.start, end: c.end, editing: Some(id) });
    ui.draft_text = focused(TextEdit::new(&c.text));
    ui.draft_severity = c.severity;
}

pub fn delete_line_comment(s: &mut State, id: u64) {
    if let Some(r) = s.review.as_mut() {
        r.line_comments.retain(|c| c.id != id);
    }
}

fn set_hover(s: &mut State, at: (String, Side, u32), inside: bool) {
    let ui = &mut s.review_ui.chapters;
    if inside {
        ui.hover = Some(at);
    } else if ui.hover.as_ref() == Some(&at) {
        ui.hover = None;
    }
}

// ---------------------------------------------------------------------------
// File card

/// One file: summary, then a bordered box with the header (fold, kind icon,
/// path, comment count, +/-) over the diff in `s.diff_mode`.
pub fn file_card(s: &State, path: &str, summary: Option<&str>, k: &Kit) -> El {
    let m = colors();
    let Some(r) = s.review.as_ref() else { return el() };
    let Some(fi) = r.files.iter().position(|f| f.path == path) else {
        return row()
            .key(format!("review/file-missing/{path}"))
            .w_full()
            .h(36.0)
            .px(12.0)
            .gap(8.0)
            .items_center()
            .radius(size::RADIUS_MD)
            .border(1.0, m.border)
            .child(path_label(path).shrink().min_w(0.0))
            .child(spacer())
            .child(Badge::new("outdated").build(k));
    };
    let f = &r.files[fi];
    let kind = kinds::file_kind(&f.path, &f.unified);
    let folded = file_folded(s, f);
    let count = r.line_comments.iter().filter(|c| c.file == f.path).count();

    let owned = f.path.clone();
    let mut header = row()
        .key(format!("review/file/{fi}/header"))
        .role("button")
        .label(if folded { format!("Show diff of {path}") } else { format!("Hide diff of {path}") })
        .w_full()
        .h(36.0)
        .px(12.0)
        .gap(8.0)
        .items_center()
        .fill(m.surface)
        .hover_fill(m.hover)
        .help(if folded { "Show diff" } else { "Hide diff" })
        .press_fill(m.muted)
        .expanded(!folded)
        .on_press(move |s: &mut State| toggle_file(s, &owned))
        .child(ui::icon(if folded { &icons::CHEVRON_RIGHT } else { &icons::CHEVRON_DOWN }, m.fg_muted))
        .child(rune::icon(kind.icon(), 14.0).color(m.fg_muted).help(kind.label()))
        .child(path_label(&f.path).shrink().min_w(0.0))
        .child(spacer());
    if !folded {
        header = header.border_sides([0.0, 0.0, 1.0, 0.0], m.border);
    }
    // A decision nobody made explicitly, pinned to the file it lives in.
    if let Some(w) = r.guide.as_ref().and_then(|g| g.whiteboard.as_ref()) {
        let pinned = w.decisions.iter().find_map(|d| {
            let at = d.refs.iter().find(|cr| cr.file == f.path)?;
            crate::views::review::whiteboard::atoms::flagged(d.provenance).then_some((d, at))
        });
        if let Some((d, at)) = pinned {
            let lines = if at.start == at.end { format!("line {}", at.start) } else { format!("lines {}–{}", at.start, at.end) };
            header = header.child(
                row()
                    .key(format!("review/file/{fi}/pin"))
                    .gap(6.0)
                    .items_center()
                    .help(format!("{}: {}", d.area, d.choice.replace('`', "")))
                    .child(crate::views::review::whiteboard::atoms::pill(d.provenance, k))
                    .child(text(d.area.clone()).font(ty::LABEL_MEDIUM).color(m.fg).nowrap())
                    .child(text(lines).font(ty::META).color(m.fg_muted).nowrap()),
            );
        }
    }
    if kind == FileKind::Generated {
        header = header.child(Badge::new("Generated").variant(BadgeVariant::Subtle).build(k));
    }
    if count > 0 {
        header = header.child(
            Badge::new(format!("{count} comment{}", if count == 1 { "" } else { "s" }))
                .build(k),
        );
    }
    header = keyable(header.child(stats(f.additions(), f.deletions())), k);

    let mut bx = col()
        .key(format!("review/file/{fi}/box"))
        .w_full()
        .min_w(0.0)
        .radius(size::RADIUS_MD)
        .border(1.0, m.border)
        .border_layout()
        .clip_rounded(size::RADIUS_MD)
        .child(header);
    if !folded {
        bx = bx.child(kept_body(s, fi, f, k));
    } else if kind == FileKind::Generated {
        bx = bx.child(
            row()
                .w_full()
                .px(12.0)
                .py(8.0)
                .border_sides([1.0, 0.0, 0.0, 0.0], m.border)
                .fill(m.bg)
                .child(text("Generated file, folded. Open it if you want to read it.").font(ty::META).color(m.fg_muted)),
        );
    }

    let mut card = col().key(file_key(fi)).w_full().min_w(0.0).gap(6.0);
    if let Some(sum) = summary.filter(|t| !t.is_empty()) {
        card = card.child(col().w_full().min_w(0.0).child(kinds::inline(sum, ty::LABEL, m.fg_muted)));
    }
    card.child(bx)
}

// ---------------------------------------------------------------------------
// Diff body

/// The selection scope of a file's lines (see `views::diff::select`).
fn scope(path: &str) -> String {
    format!("review/{path}")
}

/// Lines picked in a file's gutter: a click (or Enter) goes through
/// [`press_line`]; a drag or Shift-click range opens the range composer.
pub fn pick_lines(s: &mut State, file: &str, c: Commit, tx: &mut Tx) {
    if c.start == c.end {
        press_line(s, file, c.side, c.start, c.shift, tx);
    } else {
        select_range(s, file, c.side, c.start, c.end, tx);
    }
}

/// Open the composer on `start..=end`: the open draft on this file and side moves
/// there with its text; otherwise as [`press_line`] does for a new line.
pub fn select_range(s: &mut State, file: &str, side: Side, start: u32, end: u32, tx: &mut Tx) {
    if let Some(d) = s.review_ui.chapters.draft.as_mut()
        && d.file == file
        && d.side == side
        && d.editing.is_none()
    {
        d.start = start;
        d.end = end;
        show_composer(tx);
        return;
    }
    drafts::keep(s, Which::Line);
    let ui = &mut s.review_ui.chapters;
    ui.draft = Some(Draft { file: file.to_owned(), side, start, end, editing: None });
    ui.draft_severity = Severity::default();
    let held = drafts::kept(s, Which::Line).unwrap_or_default();
    s.review_ui.chapters.draft_text = focused(TextEdit::new(held));
    show_composer(tx);
}

/// [`body`], kept between frames until something it draws from changes, so typing a comment
/// builds only the file it's on. Anything new it reads must join the inputs here, or the page
/// keeps showing the old lines. A file with a composer or comments is built each time.
fn kept_body(s: &State, fi: usize, f: &FileDiff, k: &Kit) -> El {
    let ui = &s.review_ui.chapters;
    let commented = ui.draft.as_ref().is_some_and(|d| d.file == f.path)
        || s.review.as_ref().is_some_and(|r| {
            r.line_comments.iter().any(|c| c.file == f.path) || r.carry_over.iter().any(|e| e.file == f.path)
        });
    if commented {
        return body(s, fi, f, k);
    }
    let hover = ui.hover.as_ref().filter(|h| h.0 == f.path).map(|h| (side_tag(h.1), h.2));
    let drag = s.diff_ui.drag.as_ref().filter(|d| d.scope == scope(&f.path)).map(|d| (side_tag(d.side), d.anchor, d.head));
    // This page's mode, not the setting: one column is always unified.
    let inputs = (diff::hunks_version(s, f, diff_mode(s)), hover, drag);
    rune::memo::region_with(format!("review/file/{fi}/body"), inputs, || body(s, fi, f, k))
}

fn body(s: &State, fi: usize, f: &FileDiff, k: &Kit) -> El {
    let m = colors();
    let p = model::parsed(f);
    if p.hunks.is_empty() {
        return col()
            .key(format!("review/file/{fi}/body"))
            .w_full()
            .min_w(0.0)
            .fill(m.bg)
            .child(
                row().w_full().h(40.0).px(16.0).items_center().child(text("No textual changes").font(ty::LABEL).color(m.fg_muted)),
            );
    }
    if f.unified.lines().count() > 400 {
        return virtual_body(s, fi, f, p, k);
    }
    let mut out = col().key(format!("review/file/{fi}/body")).w_full().min_w(0.0).fill(m.bg);
    let syn = syntax::of(&p);
    let mut placed: Vec<Anchor> = Vec::new();
    let mode = diff_mode(s);
    let gutter_w = match mode {
        DiffMode::Unified => NUM_W * 2.0 + SIGN_W,
        DiffMode::Split => NUM_W + SIGN_W,
    };
    let fc = FileCx { s, fi, f, syn };
    for (si, seg) in model::segments(&p, diff::revealed(s, p.id)).into_iter().enumerate() {
        match seg {
            Seg::Header(h) => out = out.child(hunk_header(&p.hunks[h].header(), si == 0)),
            Seg::Sep { gap, hidden, up, down, hunk } => {
                let header = hunk.map(|h| p.hunks[h].header());
                out = out.child(diff::expander(&format!("review/f{fi}/gap{gap}"), &p, gap, hidden, (up, down), header, LINE_H + 6.0, header_fill(), si == 0, gutter_w));
            }
            Seg::Ctx(l) => {
                let at = format!("x{}", l.new.unwrap_or(0));
                out = match mode {
                    DiffMode::Unified => fc.unified(out, &at, &l, &mut placed, k),
                    DiffMode::Split => fc.split(out, &at, Some(&l), Some(&l), &mut placed, k),
                };
            }
            Seg::Hunk(hi) => {
                let h = &p.hunks[hi];
                match mode {
                    DiffMode::Unified => {
                        for (li, l) in h.lines.iter().enumerate() {
                            out = fc.unified(out, &format!("{hi}/{li}"), &LineView::from(l), &mut placed, k);
                        }
                    }
                    DiffMode::Split => {
                        for (ri, sr) in h.split_rows().enumerate() {
                            let (old, new) = match sr {
                                SplitRow::Pair { del, add } => (Some(&h.lines[del]), Some(&h.lines[add])),
                                SplitRow::Line(i) => {
                                    let l = &h.lines[i];
                                    match l.kind {
                                        LineKind::Context => (Some(l), Some(l)),
                                        LineKind::Removed => (Some(l), None),
                                        LineKind::Added => (None, Some(l)),
                                    }
                                }
                            };
                            let (old, new) = (old.map(LineView::from), new.map(LineView::from));
                            out = fc.split(out, &format!("{hi}/{ri}"), old.as_ref(), new.as_ref(), &mut placed, k);
                        }
                    }
                }
            }
        }
    }
    // Comments whose lines aren't in the shown hunks still show, at the end.
    if let Some(r) = s.review.as_ref() {
        let stray: Vec<&LineComment> = r
            .line_comments
            .iter()
            .filter(|c| c.file == f.path && !placed.contains(&(c.side, c.end)))
            .collect();
        if !stray.is_empty() {
            out = out.child(
                row()
                    .w_full()
                    .px(12.0)
                    .pt(8.0)
                    .border_sides([1.0, 0.0, 0.0, 0.0], m.border)
                    .child(text("On lines outside this diff").font(ty::META).color(m.fg_faint)),
            );
            for c in stray {
                out = out.child(comment_or_editor(s, f, c, k));
            }
        }
    }
    out
}

/// Virtualized variant of [`body`] for large chapter files (> 400 lines), so huge files in
/// Guided Review mount only visible chunks and run syntax highlighting lazily.
fn virtual_body(s: &State, fi: usize, f: &FileDiff, p: Rc<model::Parsed>, k: &Kit) -> El {
    use std::collections::HashSet;
    use std::hash::{Hash, Hasher};

    enum VChunk {
        Header { hunk: usize, first: bool },
        Sep { gap: usize, hidden: u32, up: bool, down: bool, hunk: Option<usize>, first: bool },
        Ctx { gap: usize, lines: Vec<u32> },
        Unified { hunk: usize, start: usize, end: usize },
        Split { hunk: usize, rows: Vec<SplitRow>, start_row: usize },
        StrayComments { ids: Vec<u64> },
    }
    const CHUNK: usize = 20;
    let m = colors();
    let mode = diff_mode(s);
    let rev = diff::revealed(s, p.id);
    let mut chunks: Vec<(String, VChunk)> = Vec::new();
    let mut rendered_anchors: HashSet<(char, u32)> = HashSet::new();
    let mut ctx_gap: Option<usize> = None;
    let mut ctx_lines: Vec<u32> = Vec::new();
    let flush_ctx = |chunks: &mut Vec<(String, VChunk)>, ctx_gap: &mut Option<usize>, ctx_lines: &mut Vec<u32>| {
        if let Some(gap) = ctx_gap.take()
            && !ctx_lines.is_empty()
        {
            let lines = std::mem::take(ctx_lines);
            chunks.push((format!("review/f{fi}/x{gap}_{}", lines[0]), VChunk::Ctx { gap, lines }));
        }
    };
    for (si, seg) in model::segments(&p, rev).into_iter().enumerate() {
        let first = si == 0;
        match seg {
            Seg::Header(h) => {
                flush_ctx(&mut chunks, &mut ctx_gap, &mut ctx_lines);
                chunks.push((format!("review/f{fi}/h{h}"), VChunk::Header { hunk: h, first }));
            }
            Seg::Sep { gap, hidden, up, down, hunk } => {
                flush_ctx(&mut chunks, &mut ctx_gap, &mut ctx_lines);
                chunks.push((format!("review/f{fi}/gap{gap}"), VChunk::Sep { gap, hidden, up, down, hunk, first }));
            }
            Seg::Ctx(l) => {
                if let Some(a) = anchor_of(&l) {
                    rendered_anchors.insert((side_tag(a.0), a.1));
                }
                let new_num = l.new.unwrap_or(0);
                let gap = p.gaps.iter().position(|g| new_num >= g.new && new_num < g.new + g.len).unwrap_or(0);
                if ctx_gap.is_some_and(|g| g != gap) || ctx_lines.len() >= CHUNK {
                    flush_ctx(&mut chunks, &mut ctx_gap, &mut ctx_lines);
                }
                ctx_gap = Some(gap);
                ctx_lines.push(new_num);
            }
            Seg::Hunk(hi) => {
                flush_ctx(&mut chunks, &mut ctx_gap, &mut ctx_lines);
                let h = &p.hunks[hi];
                for l in &h.lines {
                    if let Some(a) = anchor_of(&LineView::from(l)) {
                        rendered_anchors.insert((side_tag(a.0), a.1));
                    }
                }
                match mode {
                    DiffMode::Unified => {
                        let mut start = 0;
                        while start < h.lines.len() {
                            let end = (start + CHUNK).min(h.lines.len());
                            chunks.push((format!("review/f{fi}/h{hi}/u{start}"), VChunk::Unified { hunk: hi, start, end }));
                            start = end;
                        }
                    }
                    DiffMode::Split => {
                        let all: Vec<SplitRow> = h.split_rows().collect();
                        let mut start = 0;
                        while start < all.len() {
                            let end = (start + CHUNK).min(all.len());
                            chunks.push((
                                format!("review/f{fi}/h{hi}/s{start}"),
                                VChunk::Split { hunk: hi, rows: all[start..end].to_vec(), start_row: start },
                            ));
                            start = end;
                        }
                    }
                }
            }
        }
    }
    flush_ctx(&mut chunks, &mut ctx_gap, &mut ctx_lines);

    // Preserve the fallback for saved comments whose anchor is outside the shown hunks.
    if let Some(r) = s.review.as_ref() {
        let stray_ids: Vec<u64> = r
            .line_comments
            .iter()
            .filter(|c| c.file == f.path && !rendered_anchors.contains(&(side_tag(c.side), c.end)))
            .map(|c| c.id)
            .collect();
        if !stray_ids.is_empty() {
            chunks.push((format!("review/f{fi}/stray-comments"), VChunk::StrayComments { ids: stray_ids }));
        }
    }

    let count = chunks.len();
    let chunks_rc = Rc::new(chunks);
    let key_chunks = Rc::clone(&chunks_rc);
    let build_chunks = Rc::clone(&chunks_rc);
    let file_owned = f.clone();
    let kit_owned = k.clone();
    let hover = s.review_ui.chapters.hover.as_ref().filter(|h| h.0 == f.path).map(|h| (side_tag(h.1), h.2));
    let drag = s.diff_ui.drag.as_ref().filter(|d| d.scope == scope(&f.path)).map(|d| (side_tag(d.side), d.anchor, d.head));
    let draft_v = s
        .review_ui
        .chapters
        .draft
        .as_ref()
        .filter(|d| d.file == f.path)
        .map(|d| (side_tag(d.side), d.start, d.end, d.editing));
    let mut ann_hasher = std::collections::hash_map::DefaultHasher::new();
    if draft_v.is_some() {
        s.review_ui.chapters.draft_text.text.hash(&mut ann_hasher);
        std::mem::discriminant(&s.review_ui.chapters.draft_severity).hash(&mut ann_hasher);
    }
    if let Some(r) = s.review.as_ref() {
        r.round_at.hash(&mut ann_hasher);
        for c in r.line_comments.iter().filter(|c| c.file == f.path) {
            (
                c.id,
                side_tag(c.side),
                c.start,
                c.end,
                std::mem::discriminant(&c.severity),
                c.from_last_round,
                c.text.as_str(),
            )
                .hash(&mut ann_hasher);
        }
        for e in r.carry_over.iter().filter(|e| e.file == f.path) {
            (
                e.id,
                e.line,
                std::mem::discriminant(&e.decision),
                std::mem::discriminant(&e.status),
                std::mem::discriminant(&e.severity),
                e.text.as_str(),
            )
                .hash(&mut ann_hasher);
        }
    }
    let version = (
        diff::hunks_version(s, f, mode),
        hover,
        drag,
        draft_v,
        ann_hasher.finish(),
    );

    col()
        .key(format!("review/file/{fi}/body"))
        .w_full()
        .min_w(0.0)
        .fill(m.bg)
        .growth(GrowthSpec::default())
        .virtual_rows(
            count,
            LINE_H * 10.0,
            move |_s: &State, i: usize| Cow::Owned(key_chunks[i].0.clone()),
            move |s: &State, i: usize| {
                let gutter_w = match mode {
                    DiffMode::Unified => NUM_W * 2.0 + SIGN_W,
                    DiffMode::Split => NUM_W + SIGN_W,
                };
                let (ckey, kind) = &build_chunks[i];
                let mut placed = Vec::new();
                match kind {
                    VChunk::Header { hunk, first } => hunk_header(&p.hunks[*hunk].header(), *first),
                    VChunk::Sep { gap, hidden, up, down, hunk, first } => {
                        let header = hunk.map(|h| p.hunks[h].header());
                        diff::expander(ckey, &p, *gap, *hidden, (*up, *down), header, LINE_H + 6.0, header_fill(), *first, gutter_w)
                    }
                    VChunk::Ctx { gap, lines } => {
                        let syn = syntax::of(&p);
                        let fc = FileCx { s, fi, f: &file_owned, syn };
                        let mut box_el = col().w_full().min_w(0.0);
                        for &new_num in lines {
                            if let Some(l) = p.gap_line(*gap, new_num) {
                                let at = format!("x{new_num}");
                                box_el = match mode {
                                    DiffMode::Unified => fc.unified(box_el, &at, &l, &mut placed, &kit_owned),
                                    DiffMode::Split => fc.split(box_el, &at, Some(&l), Some(&l), &mut placed, &kit_owned),
                                };
                            }
                        }
                        box_el
                    }
                    VChunk::Unified { hunk, start, end } => {
                        let syn = syntax::of(&p);
                        let fc = FileCx { s, fi, f: &file_owned, syn };
                        let h = &p.hunks[*hunk];
                        let mut box_el = col().w_full().min_w(0.0);
                        for li in *start..*end {
                            box_el = fc.unified(box_el, &format!("{hunk}/{li}"), &LineView::from(&h.lines[li]), &mut placed, &kit_owned);
                        }
                        box_el
                    }
                    VChunk::Split { hunk, rows, start_row } => {
                        let syn = syntax::of(&p);
                        let fc = FileCx { s, fi, f: &file_owned, syn };
                        let h = &p.hunks[*hunk];
                        let mut box_el = col().w_full().min_w(0.0);
                        for (off, &sr) in rows.iter().enumerate() {
                            let ri = *start_row + off;
                            let (old, new) = match sr {
                                SplitRow::Pair { del, add } => (Some(&h.lines[del]), Some(&h.lines[add])),
                                SplitRow::Line(idx) => {
                                    let l = &h.lines[idx];
                                    match l.kind {
                                        LineKind::Context => (Some(l), Some(l)),
                                        LineKind::Removed => (Some(l), None),
                                        LineKind::Added => (None, Some(l)),
                                    }
                                }
                            };
                            let (old, new) = (old.map(LineView::from), new.map(LineView::from));
                            box_el = fc.split(box_el, &format!("{hunk}/{ri}"), old.as_ref(), new.as_ref(), &mut placed, &kit_owned);
                        }
                        box_el
                    }
                    VChunk::StrayComments { ids } => {
                        let m = colors();
                        let mut box_el = col().w_full().min_w(0.0).child(
                            row()
                                .w_full()
                                .px(12.0)
                                .pt(8.0)
                                .border_sides([1.0, 0.0, 0.0, 0.0], m.border)
                                .child(text("On lines outside this diff").font(ty::META).color(m.fg_faint)),
                        );
                        if let Some(r) = s.review.as_ref() {
                            for id in ids {
                                if let Some(c) = r.line_comments.iter().find(|c| c.id == *id) {
                                    box_el = box_el.child(comment_or_editor(s, &file_owned, c, &kit_owned));
                                }
                            }
                        }
                        box_el
                    }
                }
            },
        )
        .virtual_rows_version(version)
        .virtual_overscan(0.75, 0.35)
}

/// Drawing one file's rows.
struct FileCx<'a> {
    s: &'a State,
    fi: usize,
    f: &'a FileDiff,
    syn: Option<&'a FileSyntax>,
}

impl FileCx<'_> {
    /// A unified row, then whatever ends on its line.
    fn unified(&self, out: El, at: &str, l: &LineView, placed: &mut Vec<Anchor>, k: &Kit) -> El {
        let out = out.child(unified_row(self.s, self.fi, self.f, at, l, self.syn));
        match anchor_of(l) {
            Some(a) => {
                placed.push(a);
                annotations(out, self.s, self.f, &[a], k)
            }
            None => out,
        }
    }

    /// A split row, then whatever ends on its lines.
    fn split(&self, out: El, at: &str, old: Option<&LineView>, new: Option<&LineView>, placed: &mut Vec<Anchor>, k: &Kit) -> El {
        let out = out.child(split_row(self.s, self.fi, self.f, at, old, new, self.syn));
        let mut here: Vec<Anchor> = Vec::new();
        for a in [old.and_then(anchor_of), new.and_then(anchor_of)].into_iter().flatten() {
            if !here.contains(&a) {
                here.push(a);
            }
        }
        placed.extend(here.iter().copied());
        annotations(out, self.s, self.f, &here, k)
    }
}

/// How the review draws diffs: the app's setting, but always unified in one
/// column. Split halves there are about 330pt each: an added file leaves one
/// half blank and wraps every line of the other.
pub fn diff_mode(s: &State) -> DiffMode {
    if frame::is_compact(s) { DiffMode::Unified } else { s.diff_mode }
}

fn header_fill() -> Color {
    let m = colors();
    crate::theme::tint(m.surface, m.bg, 0.4)
}

fn hunk_header(header: &str, first: bool) -> El {
    let m = colors();
    row()
        .w_full()
        .h(LINE_H + 6.0)
        .px(16.0)
        .items_center()
        .fill(header_fill())
        .border_sides([if first { 0.0 } else { 1.0 }, 0.0, 1.0, 0.0], m.border)
        .child(text(header.to_owned()).font(ty::MONO).color(m.fg_faint).nowrap().truncate())
}

/// Whether line `a` is in the composer's range, or in the drag going on.
fn in_draft(s: &State, path: &str, a: Anchor) -> bool {
    select::live(s, &scope(path), a.0, a.1).unwrap_or_else(|| {
        s.review_ui.chapters.draft.as_ref().is_some_and(|d| d.file == path && d.side == a.0 && a.1 >= d.start && a.1 <= d.end)
    })
}

fn number(n: Option<u32>, color: Color) -> El {
    row()
        .w(NUM_W)
        .h(LINE_H)
        .px(8.0)
        .items_center()
        .justify_end()
        .child(text(n.map(|n| n.to_string()).unwrap_or_default()).font(ty::MONO).color(color))
}

/// The "+" that shows over the sign column while the line's gutter is hovered.
fn plus_or_sign(kind: LineKind, t: Option<&Tint>, hovered: bool) -> El {
    let m = colors();
    if hovered {
        return row().w(SIGN_W).h(LINE_H).center().child(
            row()
                .size(16.0, 16.0)
                .radius(size::RADIUS_SM)
                .fill(m.fg)
                .center()
                .child(rune::icon(&icons::PLUS, 12.0).color(m.bg)),
        );
    }
    let s = match kind {
        LineKind::Added => "+",
        LineKind::Removed => "−",
        LineKind::Context => "",
    };
    row().w(SIGN_W).h(LINE_H).center().child(text(s).font(ty::MONO).color(t.map_or(m.fg_faint, |t| t.sign)))
}

/// The pressable gutter: line number(s) and the sign / "+" column. Click, Enter
/// or Space comments on the line; Shift-click or a drag picks a range.
fn gutter(s: &State, f: &FileDiff, key: String, l: &LineView, numbers: &[Option<u32>], t: Option<&Tint>) -> El {
    let m = colors();
    let Some(a) = anchor_of(l) else {
        let mut g = row().min_h(LINE_H).items_start();
        for n in numbers {
            g = g.child(number(*n, m.fg_faint));
        }
        return g.child(plus_or_sign(l.kind, t, false));
    };
    let hover_at = (f.path.clone(), a.0, a.1);
    let hovered = s.review_ui.chapters.hover.as_ref() == Some(&hover_at);
    let selected = in_draft(s, &f.path, a);
    let num_color = if selected { m.fg } else if t.is_some() { m.fg_muted } else { m.fg_faint };
    let mut g = row()
        .key(key)
        .role("button")
        .label(format!("Comment on line {}", a.1))
        .help("Click to comment; Shift-click or drag for a range")
        .cursor(rune::Cursor::Pointer)
        .min_h(LINE_H)
        .items_start()
        .hover_fill(m.hover)
        .press_fill(m.muted);
    for n in numbers {
        g = g.child(number(*n, num_color));
    }
    g = g.child(plus_or_sign(l.kind, t, hovered));
    g = if selected {
        g.fill(diff::selected_gutter())
    } else if let Some(t) = t {
        g.fill(t.gutter)
    } else {
        g
    };
    let hover_path = f.path.clone();
    let g = g.focusable(true).press_on_return().focus_ring(2.0, -2.0, ring_color()).on_hover_change(move |s: &mut State, inside: bool, _tx: &mut Tx| {
        set_hover(s, (hover_path.clone(), a.0, a.1), inside);
    });
    let (open_path, pick_path) = (f.path.clone(), f.path.clone());
    select::gutter(
        g,
        scope(&f.path),
        a.0,
        a.1,
        Rc::new(move |s: &State| {
            s.review_ui.chapters.draft.as_ref().filter(|d| d.file == open_path && d.editing.is_none()).map(|d| (d.side, d.start, d.end))
        }),
        Rc::new(move |s: &mut State, c: Commit, tx: &mut Tx| pick_lines(s, &pick_path, c, tx)),
    )
}

fn code(l: &LineView, t: Option<&Tint>, syn: Option<&FileSyntax>) -> El {
    let e = diff::code_text(l, t, syn, ty::MONO).wrap().grow(1.0).shrink().min_w(0.0);
    row().grow(1.0).w(0.0).min_w(0.0).min_h(LINE_H).items_start().pl(4.0).pr(8.0).child(e)
}

/// What a drag reads back from a row: its line numbers.
fn hit(f: &FileDiff, l: &LineView) -> LineHit {
    LineHit { scope: scope(&f.path), old: l.old, new: l.new }
}

fn unified_row(s: &State, fi: usize, f: &FileDiff, at: &str, l: &LineView, syn: Option<&FileSyntax>) -> El {
    let t = tint(l.kind);
    let key = anchor_of(l).map_or_else(|| format!("review/f{fi}/l{at}"), |(side, n)| gutter_key(fi, side, n));
    let mut r = row()
        .key(format!("review/f{fi}/row/{at}"))
        .w_full()
        .min_h(LINE_H)
        .items_stretch()
        .data(hit(f, l))
        .child(gutter(s, f, key, l, &[l.old, l.new], t.as_ref()))
        .child(code(l, t.as_ref(), syn).key("code"));
    if anchor_of(l).is_some_and(|a| in_draft(s, &f.path, a)) {
        r = r.fill(diff::selected_line());
    } else if let Some(t) = &t {
        r = r.fill(t.line);
    }
    r
}

fn half(s: &State, fi: usize, f: &FileDiff, l: Option<&LineView>, old_side: bool, syn: Option<&FileSyntax>) -> El {
    let m = colors();
    let Some(l) = l else {
        return row().grow(1.0).w(0.0).min_w(0.0).min_h(LINE_H).fill(m.pane);
    };
    let t = tint(l.kind);
    let n = if old_side { l.old } else { l.new };
    let key = match anchor_of(l) {
        Some((side, line)) if old_side => format!("review/f{fi}/L{}{line}", side_tag(side)),
        Some((side, line)) => gutter_key(fi, side, line),
        None => format!("review/f{fi}/x"),
    };
    let mut h = row()
        .grow(1.0)
        .w(0.0)
        .min_w(0.0)
        .min_h(LINE_H)
        .items_stretch()
        .data(hit(f, l))
        .child(gutter(s, f, key, l, &[n], t.as_ref()))
        .child(code(l, t.as_ref(), syn).key("code"));
    if anchor_of(l).is_some_and(|a| in_draft(s, &f.path, a)) {
        h = h.fill(diff::selected_line());
    } else if let Some(t) = &t {
        h = h.fill(t.line);
    }
    h
}

fn split_row(s: &State, fi: usize, f: &FileDiff, at: &str, old: Option<&LineView>, new: Option<&LineView>, syn: Option<&FileSyntax>) -> El {
    let m = colors();
    row()
        .key(format!("review/f{fi}/row/{at}"))
        .w_full()
        .min_h(LINE_H)
        .items_stretch()
        .child(half(s, fi, f, old, true, syn).border_sides([0.0, 1.0, 0.0, 0.0], m.border).key("old"))
        .child(half(s, fi, f, new, false, syn).key("new"))
}

/// Saved comments ending on these anchors, last review's comments still to
/// settle on them, then the composer if it ends here.
fn annotations(mut out: El, s: &State, f: &FileDiff, anchors: &[Anchor], k: &Kit) -> El {
    let Some(r) = s.review.as_ref() else { return out };
    let ui = &s.review_ui.chapters;
    for a in anchors {
        if a.0 == Side::Additions {
            for e in r.carry_over.iter().filter(|e| {
                e.decision == CarryDecision::Pending && e.on_lines() && e.status != CarryStatus::Gone && e.file == f.path && e.line == a.1
            }) {
                out = out.child(carry_card(&r.round_at, e, k));
            }
        }
        for c in r.line_comments.iter().filter(|c| c.file == f.path && c.side == a.0 && c.end == a.1) {
            if ui.draft.as_ref().is_some_and(|d| d.editing == Some(c.id)) {
                continue;
            }
            out = out.child(comment_card(c, k));
        }
        if let Some(d) = ui.draft.as_ref().filter(|d| d.file == f.path && d.side == a.0 && d.end == a.1) {
            out = out.child(composer(s, f, d, k));
        }
    }
    out
}

fn comment_or_editor(s: &State, f: &FileDiff, c: &LineComment, k: &Kit) -> El {
    match s.review_ui.chapters.draft.as_ref() {
        Some(d) if d.editing == Some(c.id) => composer(s, f, d, k),
        _ => comment_card(c, k),
    }
}

/// A saved line comment: severity, "From last round", the lines, the text, Edit / Delete.
fn comment_card(c: &LineComment, k: &Kit) -> El {
    let m = colors();
    let id = c.id;
    let mut extra = Vec::new();
    if c.from_last_round {
        extra.push(
            row()
                .help("From your last round; the code it's on hasn't changed")
                .child(Badge::new("From last round").variant(BadgeVariant::Subtle).build(k)),
        );
    }
    let range = if c.start == c.end { format!("Line {}", c.start) } else { format!("Lines {}–{}", c.start, c.end) };
    extra.push(text(range).font(ty::META_MONO).color(m.fg_muted));
    row().key(format!("review/lc/{id}/row")).w_full().px(12.0).py(8.0).fill(m.bg).child(shared_comment_card(
        format!("review/lc/{id}"),
        c.severity,
        &c.text,
        extra,
        move |s: &mut State| edit_line_comment(s, id),
        move |s: &mut State| delete_line_comment(s, id),
        k,
    ))
}

/// A comment from the last review still to settle, on its line: "Still
/// applies" puts it back as a line comment, "Resolved" drops it.
fn carry_card(round_at: &str, e: &CarryEntry, k: &Kit) -> El {
    let m = colors();
    let id = e.id;
    let status = match e.status {
        CarryStatus::Same => "code unchanged",
        CarryStatus::Moved => "moved, unchanged",
        CarryStatus::Changed => "code changed",
        CarryStatus::Gone => "no longer in the diff",
    };
    let unchanged = matches!(e.status, CarryStatus::Same | CarryStatus::Moved);
    let (keep_v, resolve_v) =
        if unchanged { (ButtonVariant::Neutral, ButtonVariant::Ghost) } else { (ButtonVariant::Ghost, ButtonVariant::Neutral) };
    let when = if round_at.is_empty() { status.to_owned() } else { format!("{round_at} · {status}") };
    row().key(format!("review/carry/{id}/inline-row")).w_full().px(12.0).py(8.0).fill(m.bg).child(
        col()
            .key(format!("review/carry/{id}/inline"))
            .w_full()
            .gap(8.0)
            .padding(12.0)
            .radius(size::RADIUS_MD)
            .border(1.0, m.border)
            .fill(m.surface)
            .child(
                row()
                    .w_full()
                    .gap(8.0)
                    .items_center()
                    .child(ui::icon(&icons::HISTORY, m.fg_muted))
                    .child(text("From your last review").font(ty::LABEL_MEDIUM).color(m.fg).nowrap())
                    .child(text(when).font(ty::META).color(m.fg_muted).truncate().shrink().min_w(0.0))
                    .child(spacer())
                    .child(super::severity_badge(e.severity, k)),
            )
            .child(
                row()
                    .w_full()
                    .gap(12.0)
                    .items_center()
                    .child(kinds::inline(&e.text, ty::LABEL, m.fg).grow(1.0).shrink())
                    .child(
                        Button::new("Still applies")
                            .variant(keep_v)
                            .control_size(ControlSize::Small)
                            .help("Add it back to this review, on this line")
                            .on_press(move |s: &mut State| crate::views::review::memory::keep(s, id))
                            .build(k)
                            .key(format!("review/carry/{id}/inline/keep")),
                    )
                    .child(
                        Button::new("Resolved")
                            .variant(resolve_v)
                            .control_size(ControlSize::Small)
                            .on_press(move |s: &mut State| crate::views::review::memory::resolve(s, id))
                            .build(k)
                            .key(format!("review/carry/{id}/inline/resolve")),
                    ),
            ),
    )
}

/// The inline composer under a line or range.
fn composer(s: &State, f: &FileDiff, d: &Draft, k: &Kit) -> El {
    let m = colors();
    let ui = &s.review_ui.chapters;
    let label = if d.start == d.end { format!("Line {}", d.start) } else { format!("Lines {}–{}", d.start, d.end) };
    let snippet = kinds::lines_from_patch(&f.unified, d.side, d.start, d.end);
    let mut context = vec![context_tag(label.clone(), k)];
    if d.side == Side::Deletions {
        context.push(Badge::new("Removed lines").variant(BadgeVariant::Subtle).build(k));
    }
    if let Some(first) = snippet.first() {
        context.push(text(first.trim().to_owned()).font(ty::MONO).color(m.fg_muted).nowrap().truncate().shrink());
    }
    let name = f.path.rsplit('/').next().unwrap_or(&f.path);
    let spec = ComposerSpec {
        key: LINE_COMPOSER.into(),
        placeholder: "Leave a comment",
        label: format!("Comment on {} of {name}", label.to_lowercase()),
        editing: d.editing.is_some(),
        context,
        edit: |s: &mut State| &mut s.review_ui.chapters.draft_text,
        set_severity: |s, v| s.review_ui.chapters.draft_severity = v,
        save: save_draft,
        cancel: cancel_draft,
    };
    row().key("review/composer/row").w_full().px(12.0).py(8.0).fill(m.bg).child(shared_composer(&ui.draft_text, ui.draft_severity, spec, k))
}

// ---------------------------------------------------------------------------
// Scenes

/// Chapter 01's code with the unchanged lines opened: all of `client.ts` above
/// `refund()` and the lines between `service.ts`'s hunks.
pub fn scene_expanded(s: &mut State) {
    use crate::mock_guide as mg;
    super::ready_review(s);
    super::show_code(s, 0);
    frame::go(s, frame::Stop::Card(0), 0);
    let files = s.review.as_ref().map(|r| r.files.clone()).unwrap_or_default();
    for f in &files {
        if f.path == mg::CLIENT {
            diff::expand_file(s, f, 0, model::Expand::All);
        }
        if f.path == mg::SERVICE {
            diff::expand_file(s, f, 1, model::Expand::All);
        }
    }
    let fi = files.iter().position(|f| f.path == mg::CLIENT).unwrap_or(0);
    super::scene_scroll(s, file_key(fi), 12.0);
}

/// Chapter 01's code with `client.ts` at the top of the pane, nothing open yet.
pub fn scene_client_code(s: &mut State) {
    use crate::mock_guide as mg;
    super::ready_review(s);
    super::show_code(s, 0);
    frame::go(s, frame::Stop::Card(0), 0);
    let fi = s.review.as_ref().and_then(|r| r.files.iter().position(|f| f.path == mg::CLIENT)).unwrap_or(0);
    super::scene_scroll(s, file_key(fi), 12.0);
}

/// A drag down `client.ts`'s line numbers, 25 to 31, before the release.
pub fn scene_drag_range(s: &mut State) {
    use crate::mock_guide as mg;
    super::ready_review(s);
    super::show_code(s, 0);
    frame::go(s, frame::Stop::Card(0), 0);
    s.diff_ui.drag = Some(select::Sel { scope: scope(mg::CLIENT), side: Side::Additions, anchor: 25, head: 31 });
    let fi = s.review.as_ref().and_then(|r| r.files.iter().position(|f| f.path == mg::CLIENT)).unwrap_or(0);
    super::scene_scroll(s, gutter_key(fi, Side::Additions, 25), 160.0);
}

#[cfg(test)]
mod tests {
    use rune::{App, Env, Runtime};

    use super::*;
    use crate::views::review::dialogs;
    use crate::views::review::frame::{READ, Stop};

    fn app(size: (f32, f32)) -> Runtime<State> {
        let mut rt = App::new(crate::spec()).headless_runtime(size, Env::new(true, 1.0));
        rt.update(|s, _| {
            dialogs::ready_1482(s);
            frame::go(s, Stop::Card(1), READ);
            s.diff_mode = DiffMode::Split;
        });
        for _ in 0..12 {
            rt.frame(1.0 / 60.0);
        }
        rt
    }

    #[test]
    fn one_column_always_reads_unified() {
        let wide = app((1440.0, 900.0));
        assert_eq!(diff_mode(&wide.state), DiffMode::Split, "two columns: split as set");

        let narrow = app((960.0, 600.0));
        assert_eq!(narrow.state.diff_mode, DiffMode::Split, "the setting is kept");
        assert_eq!(diff_mode(&narrow.state), DiffMode::Unified, "but one column draws unified");
    }

    fn rect(rt: &Runtime<State>, key: &str) -> [f32; 4] {
        rt.elements().into_iter().find(|e| e.key.as_deref() == Some(key)).unwrap_or_else(|| panic!("{key} is on show")).rect
    }

    #[test]
    fn a_line_composer_opens_in_view_with_the_keyboard() {
        for size in [(1440.0, 900.0), (960.0, 600.0)] {
            let mut rt = app(size);
            rt.update(|s, _| s.diff_mode = DiffMode::Unified);
            rt.frame(1.0 / 60.0);
            // The last commentable line on show: its composer would open at
            // the foot of the pane, or below it.
            let pane = rect(&rt, "review/work/scroll/1.1");
            let foot = pane[1] + pane[3];
            let line = rt
                .elements()
                .into_iter()
                .filter(|e| e.rect[1] + e.rect[3] <= foot)
                .filter_map(|e| e.key)
                .filter(|k| k.strip_prefix("review/f").and_then(|r| r.split_once("/a")).is_some_and(|(_, n)| n.parse::<u32>().is_ok()))
                .last()
                .expect("a line near the foot of the pane");
            rt.click(&line);
            for _ in 0..40 {
                rt.frame(1.0 / 60.0);
            }
            let c = rect(&rt, LINE_COMPOSER);
            assert!(c[1] >= pane[1] - 1.0, "{size:?}: the composer starts in the pane");
            assert!(c[1] + c[3] <= foot + 1.0, "{size:?}: the whole composer is in the pane: ends at {}, pane at {foot}", c[1] + c[3]);
            let save = rect(&rt, "review/composer/save");
            assert!(save[1] + save[3] <= foot + 1.0, "{size:?}: Comment is on screen");
            let on_field = rt.elements().into_iter().any(|e| e.focused && e.path.contains("review%2Fcomposer%2Finput"));
            assert!(on_field, "{size:?}: the composer's field has the keyboard");
        }
    }
}
