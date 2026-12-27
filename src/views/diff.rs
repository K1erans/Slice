//! Shared diff renderer: one file's diff as a header (path, +adds / −dels) over its
//! hunks, unified or split, with line numbers, add/del tints, word-change highlights,
//! syntax colours and hunk headers. Mono 12/22.
//!
//! When the diff knows the whole file (`FileDiff::head`), the unchanged lines around
//! the hunks expand from separators ("↑ Expand 20 lines", "↓ Expand 20 lines",
//! "Expand all N hidden lines"), per file per gap, kept in `State::diff_ui`. With
//! [`Comments`], the line numbers select: click, Shift-click or drag a range, which
//! goes to the page's comment flow, and its composer opens under the range.
//!
//! ```ignore
//! views::diff::file_diff(s, "history/diff/0", &commit.files[0], s.diff_mode, k)
//! ```
//!
//! The output is not scrollable by itself; put it inside a `.scroll(..)` column.
//! The pieces live in submodules shared with the review's renderer
//! (`review/chapters/lines.rs`): [`model`] (parsing, gaps, expand math),
//! [`syntax`] (languages and colours) and [`select`] (gutter selection).

pub mod model;
pub mod select;
pub mod stream;
pub mod syntax;
mod virtual_hunks;

pub use virtual_hunks::hunks_virtual_with;

use std::collections::HashMap;
use std::hash::Hash;

use rune::{Color, Cursor, El, Span, col, row, text};
use rune_kit::Kit;
use rune_kit::diff::{LineKind, SplitRow};

use crate::guide::Side;
pub use crate::state::DiffMode;
use crate::icons;
use crate::state::{FileDiff, State};
use crate::theme::{colors, size, ty};
use crate::ui;
use model::{Expand, Gap, LineView, Parsed, Revealed, Seg};
use select::{CommitFn, LineHit, OpenFn};
use syntax::FileSyntax;

thread_local! {
    /// Diff text size (pt) and "show whitespace" from Settings → Appearance; set once per
    /// frame by [`set_display`] (from `app::view`), read by every row below.
    static DISPLAY: std::cell::Cell<(u32, bool)> = const { std::cell::Cell::new((12, false)) };
}

/// Apply `s.settings.diff_font_size` and `s.settings.show_whitespace` to every diff drawn
/// after this call. `app::view` calls it at the top of each frame.
pub fn set_display(font_size: u32, show_whitespace: bool) {
    DISPLAY.with(|d| d.set((font_size, show_whitespace)));
}

/// Whether Settings → Appearance shows whitespace in diffs.
pub fn show_whitespace() -> bool {
    DISPLAY.with(|d| d.get().1)
}

pub(super) fn display_key() -> (u32, bool) {
    DISPLAY.with(|d| d.get())
}

/// Mono at the diff font size (12/22 by default: line height ≈ size × 1.8).
fn mono() -> rune::tok::TextStyle {
    let size = DISPLAY.with(|d| d.get().0) as f32;
    rune::tok::TextStyle::new(size, 400.0).lh(line_h()).family(rune::tok::Family::Mono)
}

/// Line row height for the diff font size.
fn line_h() -> f32 {
    (DISPLAY.with(|d| d.get().0) as f32 * 1.8).round()
}
/// Width of one line-number gutter.
const NUM_W: f32 = 48.0;
/// Width of the +/− sign column.
const SIGN_W: f32 = 20.0;

// ---------------------------------------------------------------------------
// State

/// Diff state shared by every page (embedded in `State` as `diff_ui`).
#[derive(Default)]
pub struct DiffUi {
    /// Unchanged lines revealed, per file ([`model::file_id`]) per gap.
    pub revealed: HashMap<u64, Vec<Revealed>>,
    /// A drag across line numbers in progress.
    pub drag: Option<select::Sel>,
    /// Shift was held when that drag started.
    pub drag_shift: bool,
}

/// How much of each gap of file `id` is on show.
pub fn revealed(s: &State, id: u64) -> &[Revealed] {
    s.diff_ui.revealed.get(&id).map_or(&[], Vec::as_slice)
}

/// One press on an expander of gap `gi` (of a file with `hunks` hunks).
pub fn expand_gap(s: &mut State, id: u64, gi: usize, g: Gap, hunks: usize, how: Expand) {
    let v = s.diff_ui.revealed.entry(id).or_default();
    if v.len() <= gi {
        v.resize(gi + 1, Revealed::default());
    }
    v[gi] = model::expand(g, v[gi], gi, hunks, how);
}

/// Opens gap `gi` of `f` one press of `how` (scenes and tests).
pub fn expand_file(s: &mut State, f: &FileDiff, gi: usize, how: Expand) {
    let p = model::parsed(f);
    if let Some(g) = p.gaps.get(gi).copied() {
        expand_gap(s, p.id, gi, g, p.hunks.len(), how);
    }
}

/// Changes on `src/ledger/client.ts`: 20 lines opened over the first hunk and the
/// whole range between the hunks.
pub fn scene_changes_expanded(s: &mut State) {
    s.route = crate::state::Route::Changes;
    let f = s.changes[1].clone();
    s.changes_ui.selected = Some(f.path.clone());
    expand_file(s, &f.diff, 0, Expand::Up);
    expand_file(s, &f.diff, 1, Expand::All);
}

/// [`scene_changes_expanded`] side by side.
pub fn scene_changes_expanded_split(s: &mut State) {
    scene_changes_expanded(s);
    s.diff_mode = DiffMode::Split;
}

/// Line comments on a diff: where a selected range goes, the range open now (drawn
/// selected; Shift extends it), and the composer drawn under its last line.
pub struct Comments {
    /// Unique per file on the page (a drag never leaves it).
    pub scope: String,
    pub open: OpenFn,
    pub commit: CommitFn,
    pub composer: Option<std::rc::Rc<dyn Fn(&State) -> El>>,
}

// ---------------------------------------------------------------------------
// File

/// One file: header (icon, path, +adds / −dels) and its hunks below.
/// `key` must be unique on screen; children are keyed under it.
pub fn file_diff(s: &State, key: &str, diff: &FileDiff, mode: DiffMode, k: &Kit) -> El {
    file_diff_with(s, key, diff, mode, None, k)
}

/// Virtualized [`file_diff`] for callers inside a vertical `.scroll(..)` viewport.
pub fn file_diff_virtual(s: &State, key: &str, diff: &FileDiff, mode: DiffMode, k: &Kit) -> El {
    col()
        .key(key)
        .w_full()
        .min_w(0.0)
        .child(file_header(&format!("{key}/header"), diff, k))
        .child(hunks_virtual(s, &format!("{key}/body"), diff, mode, k))
}

/// Virtualized [`hunks`] for callers inside a vertical `.scroll(..)` viewport.
pub fn hunks_virtual(s: &State, key: &str, diff: &FileDiff, mode: DiffMode, k: &Kit) -> El {
    hunks_virtual_with(s, key, diff, mode, None, k)
}

/// [`file_diff`] with line comments.
pub fn file_diff_with(s: &State, key: &str, diff: &FileDiff, mode: DiffMode, comments: Option<Comments>, k: &Kit) -> El {
    col()
        .key(key)
        .w_full()
        .min_w(0.0)
        .child(file_header(&format!("{key}/header"), diff, k))
        .child(hunks_with(s, &format!("{key}/body"), diff, mode, comments, k))
}

/// Just the header row of [`file_diff`]: file icon, `dir/` muted + name, then
/// `+adds −dels`. [`size::PANE_HEADER_H`] tall, so its rule lines up with the list
/// header beside it.
pub fn file_header(key: &str, diff: &FileDiff, _k: &Kit) -> El {
    let m = colors();
    let (adds, dels) = (diff.additions(), diff.deletions());
    row()
        .key(key)
        .w_full()
        .h(size::PANE_HEADER_H)
        .px(16.0)
        .gap(8.0)
        .items_center()
        .fill(m.surface)
        .border_sides([0.0, 0.0, 1.0, 0.0], m.border)
        .child(ui::icon(&icons::FILE, m.fg_muted))
        .child(path_label(&diff.path).shrink().min_w(0.0).selectable(true))
        .child(row().grow(1.0))
        .child(stats(adds, dels))
        .child(stat_bar(adds, dels))
}

/// Six blocks split green / red in proportion to added and deleted lines (empty for none).
pub fn stat_bar(adds: usize, dels: usize) -> El {
    let m = colors();
    let mut bar = row().gap(2.0).a11y_hidden();
    if adds + dels > 0 {
        let green = (adds * 6 + (adds + dels) / 2) / (adds + dels);
        let green = green.clamp(usize::from(adds > 0), 6 - usize::from(dels > 0));
        for i in 0..6 {
            bar = bar.child(row().w(5.0).h(10.0).radius(1.0).fill(if i < green { m.success } else { m.danger }));
        }
    }
    bar
}

/// Just the hunks of [`file_diff`], without the header.
#[allow(dead_code)]
pub fn hunks(s: &State, key: &str, diff: &FileDiff, mode: DiffMode, k: &Kit) -> El {
    hunks_with(s, key, diff, mode, None, k)
}

/// Everything [`hunks`] draws from, as the version of a `rune::memo` around it. Anything
/// new it reads must join this, or the page keeps showing the old diff.
pub fn hunks_version(s: &State, diff: &FileDiff, mode: DiffMode) -> impl Hash {
    let id = model::file_id(diff);
    // `is_local` picks the words for a diff without hunks.
    (id, mode, revealed(s, id), crate::theme::generation(), DISPLAY.with(|d| d.get()), s.is_local())
}

/// The hunks, with expanders around them and, with `comments`, selectable line
/// numbers. Long lines scroll sideways (each run of rows, and in split mode each
/// side, is its own horizontal viewport); code is selectable. The first header has
/// no top rule, so it never doubles the line above it.
pub fn hunks_with(s: &State, key: &str, diff: &FileDiff, mode: DiffMode, comments: Option<Comments>, _k: &Kit) -> El {
    let start = crate::profiler::is_recording().then(std::time::Instant::now);
    let m = colors();
    let p = model::parsed(diff);
    let mut body = col().key(key).w_full().min_w(0.0).fill(m.bg);
    if p.hunks.is_empty() {
        if let Some(start) = start {
            let ms = start.elapsed().as_secs_f64() * 1000.0;
            let mode_str = match mode { DiffMode::Unified => "Unified", DiffMode::Split => "Split" };
            crate::profiler::record_diff_hunks(&diff.path, mode_str, 0, 0, ms, crate::profiler::is_in_diff_memo());
        }
        return body.child(
            row()
                .w_full()
                .h(40.0)
                .px(16.0)
                .items_center()
                .child(text(if s.is_local() && !diff.unified.is_empty() { diff.unified.clone() } else { "No textual changes".into() }).font(ty::LABEL).color(m.fg_muted)),
        );
    }
    let syn = syntax::of(&p);
    let mut cx = Cx { s, comments, open: None, run: Run::default(), piece: 0, key: key.to_owned(), mode };
    cx.open = cx.comments.as_ref().and_then(|c| (c.open)(s));
    let gutter_w = match mode {
        DiffMode::Unified => NUM_W * 2.0 + SIGN_W,
        DiffMode::Split => NUM_W + SIGN_W,
    };
    let mut rendered_lines = 0usize;
    for (si, seg) in model::segments(&p, revealed(s, p.id)).into_iter().enumerate() {
        let first = si == 0;
        match seg {
            Seg::Header(h) => {
                body = cx.flush(body);
                body = body.child(hunk_header(&format!("{key}/h{h}"), &p.hunks[h].header(), first));
            }
            Seg::Sep { gap, hidden, up, down, hunk } => {
                body = cx.flush(body);
                let header = hunk.map(|h| p.hunks[h].header());
                body = body.child(expander(&format!("{key}/gap{gap}"), &p, gap, hidden, (up, down), header, line_h() + 6.0, m.pane, first, gutter_w));
            }
            Seg::Ctx(l) => {
                rendered_lines += 1;
                let k = format!("{key}/x{}", l.new.unwrap_or(0));
                body = cx.line(body, &k, &l, syn);
            }
            Seg::Hunk(h) => {
                let hk = format!("{key}/h{h}");
                let hunk = &p.hunks[h];
                match mode {
                    DiffMode::Unified => {
                        rendered_lines += hunk.lines.len();
                        for (li, l) in hunk.lines.iter().enumerate() {
                            body = cx.line(body, &format!("{hk}/l{li}"), &LineView::from(l), syn);
                        }
                    }
                    DiffMode::Split => {
                        for (ri, r) in hunk.split_rows().enumerate() {
                            rendered_lines += 1;
                            let (old, new) = match r {
                                SplitRow::Pair { del, add } => (Some(&hunk.lines[del]), Some(&hunk.lines[add])),
                                SplitRow::Line(i) => {
                                    let l = &hunk.lines[i];
                                    match l.kind {
                                        LineKind::Context => (Some(l), Some(l)),
                                        LineKind::Removed => (Some(l), None),
                                        LineKind::Added => (None, Some(l)),
                                    }
                                }
                            };
                            let (old, new) = (old.map(LineView::from), new.map(LineView::from));
                            body = cx.pair(body, &format!("{hk}/r{ri}"), old.as_ref(), new.as_ref(), syn);
                        }
                    }
                }
            }
        }
    }
    let out = cx.flush(body);
    if let Some(start) = start {
        let ms = start.elapsed().as_secs_f64() * 1000.0;
        let mode_str = match mode { DiffMode::Unified => "Unified", DiffMode::Split => "Split" };
        crate::profiler::record_diff_hunks(&diff.path, mode_str, rendered_lines, p.hunks.len(), ms, crate::profiler::is_in_diff_memo());
    }
    out
}

/// Rows not yet placed in a horizontal viewport.
#[derive(Default)]
struct Run {
    unified: Vec<El>,
    old: Vec<El>,
    new: Vec<El>,
}

/// Walking one file's rows.
struct Cx<'a> {
    s: &'a State,
    comments: Option<Comments>,
    open: Option<(Side, u32, u32)>,
    run: Run,
    piece: usize,
    key: String,
    mode: DiffMode,
}

impl Cx<'_> {
    /// Closes the rows so far into their viewport(s).
    fn flush(&mut self, body: El) -> El {
        let run = std::mem::take(&mut self.run);
        let key = format!("{}/p{}", self.key, self.piece);
        self.piece += 1;
        match self.mode {
            DiffMode::Unified if !run.unified.is_empty() => {
                body.child(h_scroll(&key, col().key("lines").w_full().children(run.unified)).w_full())
            }
            DiffMode::Split if !run.old.is_empty() => {
                let m = colors();
                body.child(
                    row()
                        .key(format!("{key}/split"))
                        .w_full()
                        .min_w(0.0)
                        .child(h_scroll(&format!("{key}/old"), col().key("lines").w_full().children(run.old)).w_frac(0.5).border_sides([0.0, 1.0, 0.0, 0.0], m.border))
                        .child(h_scroll(&format!("{key}/new"), col().key("lines").w_full().children(run.new)).w_frac(0.5)),
                )
            }
            _ => body,
        }
    }

    /// One line: a unified row, or in split mode the same line on both sides (an
    /// unchanged line) or on its own side.
    fn line(&mut self, body: El, key: &str, l: &LineView, syn: Option<&FileSyntax>) -> El {
        match self.mode {
            DiffMode::Unified => {
                let r = unified_row(key, l, syn, self.sel());
                self.run.unified.push(r);
                self.after(body, &[anchor_of(l)])
            }
            DiffMode::Split => {
                let (old, new) = match l.kind {
                    LineKind::Context => (Some(l), Some(l)),
                    LineKind::Removed => (Some(l), None),
                    LineKind::Added => (None, Some(l)),
                };
                self.pair(body, key, old, new, syn)
            }
        }
    }

    fn pair(&mut self, body: El, key: &str, old: Option<&LineView>, new: Option<&LineView>, syn: Option<&FileSyntax>) -> El {
        let (o, n) = (half(&format!("{key}/old"), old, true, syn, self.sel()), half(&format!("{key}/new"), new, false, syn, self.sel()));
        self.run.old.push(o);
        self.run.new.push(n);
        self.after(body, &[old.and_then(anchor_of), new.and_then(anchor_of)])
    }

    /// Under the last line of the open range: its composer, full width.
    fn after(&mut self, body: El, anchors: &[Option<(Side, u32)>]) -> El {
        let Some((side, _, end)) = self.open else { return body };
        if !anchors.iter().flatten().any(|a| *a == (side, end)) {
            return body;
        }
        let Some(build) = self.comments.as_mut().and_then(|c| c.composer.take()) else { return body };
        let composer = build(self.s);
        let body = self.flush(body);
        body.child(composer)
    }

    fn sel(&self) -> Option<SelCx<'_>> {
        self.comments.as_ref().map(|c| SelCx { s: self.s, c, open: self.open })
    }
}

/// What a row needs to select: the page's comments and the range open.
#[derive(Clone, Copy)]
struct SelCx<'a> {
    s: &'a State,
    c: &'a Comments,
    open: Option<(Side, u32, u32)>,
}

impl SelCx<'_> {
    fn selected(&self, a: (Side, u32)) -> bool {
        select::live(self.s, &self.c.scope, a.0, a.1)
            .unwrap_or_else(|| self.open.is_some_and(|(side, x, y)| side == a.0 && a.1 >= x && a.1 <= y))
    }

    fn hit(&self, l: &LineView) -> LineHit {
        LineHit { scope: self.c.scope.clone(), old: l.old, new: l.new }
    }

    /// The numbers as a pressable, draggable, focusable gutter.
    fn bind(&self, g: El, a: (Side, u32)) -> El {
        let m = colors();
        let side = if a.0 == Side::Deletions { "removed " } else { "" };
        let g = g
            .key("gutter")
            .role("button")
            .label(format!("Select {side}line {} to comment", a.1))
            .help("Click, Shift-click or drag to select lines")
            .cursor(Cursor::Pointer)
            .hover_fill(m.hover)
            .press_fill(m.muted)
            .focusable(true)
            .press_on_return()
            .focus_ring(2.0, -2.0, ring_color());
        select::gutter(g, self.c.scope.clone(), a.0, a.1, self.c.open.clone(), self.c.commit.clone())
    }
}

fn ring_color() -> Color {
    crate::views::review::whiteboard::atoms::ring_color()
}

/// Where a comment on line `l` anchors: removed lines on the old side, the rest on
/// the new side.
pub fn anchor_of(l: &LineView) -> Option<(Side, u32)> {
    match l.kind {
        LineKind::Removed => l.old.map(|n| (Side::Deletions, n)),
        _ => l.new.map(|n| (Side::Additions, n)),
    }
}

/// A horizontal viewport around one column of line rows: long lines scroll sideways
/// (the rows stretch to the widest line, so tints run the full width).
fn h_scroll(key: &str, lines: El) -> El {
    col().key(key.to_owned()).min_w(0.0).scroll_x().child(lines)
}

/// `dir/` in fg_muted followed by the file name in fg (LABEL 13/20, one line).
pub fn path_label(path: &str) -> El {
    let m = colors();
    let (dir, name) = match path.rfind('/') {
        Some(i) => (&path[..=i], &path[i + 1..]),
        None => ("", path),
    };
    let mut sp = Span::new(0, dir.len());
    sp.color = Some(m.fg_muted);
    text(format!("{dir}{name}")).font(ty::LABEL).color(m.fg).spans(vec![sp]).nowrap().truncate()
}

/// `+adds −dels` in success / danger (COUNT, tabular numerals); a zero is fg_faint.
pub fn stats(adds: usize, dels: usize) -> El {
    let m = colors();
    row()
        .gap(6.0)
        .items_center()
        .child(text(format!("+{adds}")).font(ty::COUNT).color(if adds > 0 { m.success } else { m.fg_faint }))
        .child(text(format!("−{dels}")).font(ty::COUNT).color(if dels > 0 { m.danger } else { m.fg_faint }))
}

// ---------------------------------------------------------------------------
// Shared pieces (also drawn by the review's renderer)

/// Tints for one kind of changed line.
pub struct Tint {
    pub line: Color,
    pub gutter: Color,
    pub word: Color,
    pub sign: Color,
}

pub fn tint(kind: LineKind) -> Option<Tint> {
    let m = colors();
    let hue = match kind {
        LineKind::Added => m.success,
        LineKind::Removed => m.danger,
        LineKind::Context => return None,
    };
    Some(Tint {
        line: crate::theme::tint(m.bg, hue, 0.085),
        gutter: crate::theme::tint(m.bg, hue, 0.14),
        word: crate::theme::tint(m.bg, hue, 0.24),
        sign: hue,
    })
}

/// The gutter of a line inside a selected range.
pub fn selected_gutter() -> Color {
    let m = colors();
    crate::theme::tint(m.bg, m.fg, 0.2)
}

/// The whole row of a line inside a selected range.
pub fn selected_line() -> Color {
    let m = colors();
    crate::theme::tint(m.bg, m.fg, 0.1)
}

/// The code text of a line in `font`: syntax colours, word changes on the tint's
/// `word` background, whitespace shown as Settings says. Callers set wrapping.
pub fn code_text(l: &LineView, t: Option<&Tint>, syn: Option<&FileSyntax>, font: rune::tok::TextStyle) -> El {
    let m = colors();
    let (shown, map) = syntax::display(l.text, show_whitespace());
    let colors = syn.map_or(&[][..], |f| f.line(l));
    let sp = syntax::spans(colors, l.changes, t.map(|t| t.word), &map);
    let mut e = text(shown).font(font).color(m.fg);
    if !sp.is_empty() {
        e = e.spans(sp);
    }
    e
}

/// The separator over an unchanged range: "↑ Expand 20 lines" (more above the hunk
/// below), "↓ Expand 20 lines" (more below the hunk above) and "Expand all N hidden
/// lines", then the `@@` header of the hunk below. Each is a button (Enter / Space).
#[allow(clippy::too_many_arguments)]
pub fn expander(key: &str, p: &Parsed, gi: usize, hidden: u32, (up, down): (bool, bool), header: Option<String>, h: f32, fill: Color, first: bool, gutter_w: f32) -> El {
    let m = colors();
    let (id, g, hunks) = (p.id, p.gaps[gi], p.hunks.len());
    let button = |k: &str, icon: &'static rune::Icon, label: String, a11y: String, how: Expand| {
        row()
            .key(format!("{key}/{k}"))
            .role("button")
            .label(a11y)
            .h(20.0)
            .px(6.0)
            .gap(4.0)
            .items_center()
            .radius(size::RADIUS_SM)
            .cursor(Cursor::Pointer)
            .hover_fill(m.hover)
            .press_fill(m.muted)
            .focusable(true)
            .press_on_return()
            .focus_ring(2.0, 0.0, ring_color())
            .child(rune::icon(icon, 12.0).color(m.fg_muted))
            .child(text(label).font(ty::META).color(m.fg_muted).nowrap())
            .on_press(move |s: &mut State| expand_gap(s, id, gi, g, hunks, how))
    };
    let mut buttons = row().min_w(gutter_w).gap(2.0).items_center().px(6.0);
    if hidden > model::STEP {
        if up {
            buttons = buttons.child(button(
                "up",
                &icons::ARROW_UP,
                format!("Expand {} lines", model::STEP),
                format!("Show {} more unchanged lines above", model::STEP),
                Expand::Up,
            ));
        }
        if down {
            buttons = buttons.child(button(
                "down",
                &icons::ARROW_DOWN,
                format!("Expand {} lines", model::STEP),
                format!("Show {} more unchanged lines below", model::STEP),
                Expand::Down,
            ));
        }
    }
    let all = if hidden == 1 { "Expand 1 hidden line".to_owned() } else { format!("Expand all {hidden} hidden lines") };
    let all_icon = match (up, down) {
        (true, false) => &icons::ARROW_UP,
        (false, true) => &icons::ARROW_DOWN,
        _ => &icons::CHEVRONS_UP_DOWN,
    };
    buttons = buttons.child(button("all", all_icon, all.clone(), all, Expand::All));
    let mut r = row()
        .key(key.to_owned())
        .w_full()
        .min_w(0.0)
        .min_h(h)
        .py(2.0)
        .pr(16.0)
        .gap(8.0)
        .items_center()
        .fill(fill)
        .border_sides([if first { 0.0 } else { 1.0 }, 0.0, if header.is_some() { 1.0 } else { 0.0 }, 0.0], m.border)
        .child(buttons);
    if let Some(hd) = header {
        r = r.child(text(hd).font(ty::MONO).color(m.fg_faint).nowrap().truncate().shrink().min_w(0.0));
    }
    r
}

// ---------------------------------------------------------------------------
// Rows

fn hunk_header(key: &str, header: &str, first: bool) -> El {
    let m = colors();
    row()
        .key(key)
        .w_full()
        .h(line_h() + 6.0)
        .px(16.0)
        .items_center()
        .fill(m.pane)
        .border_sides([if first { 0.0 } else { 1.0 }, 0.0, 1.0, 0.0], m.border)
        .child(text(header.to_owned()).font(mono()).color(m.fg_faint).nowrap().truncate())
}

fn number(n: Option<u32>, color: Color) -> El {
    row()
        .w(NUM_W)
        .h(line_h())
        .px(8.0)
        .items_center()
        .justify_end()
        .a11y_hidden()
        .child(text(n.map(|n| n.to_string()).unwrap_or_default()).font(mono()).color(color))
}

fn sign(kind: LineKind, t: Option<&Tint>) -> El {
    let s = match kind {
        LineKind::Added => "+",
        LineKind::Removed => "−",
        LineKind::Context => "",
    };
    row()
        .w(SIGN_W)
        .h(line_h())
        .center()
        .a11y_hidden()
        .child(text(s).font(mono()).color(t.map_or(colors().fg_faint, |t| t.sign)))
}

/// The code of a line. It keeps its natural width (the run scrolls sideways) and can
/// be selected and copied.
fn code(l: &LineView, t: Option<&Tint>, syn: Option<&FileSyntax>) -> El {
    row()
        .grow(1.0)
        .h(line_h())
        .pr(16.0)
        .items_center()
        .child(code_text(l, t, syn, mono()).nowrap().selectable(true))
}

/// The line numbers of a row: plain, or with comments a selecting gutter.
fn gutter(l: &LineView, numbers: &[Option<u32>], t: Option<&Tint>, sel: Option<SelCx>) -> El {
    let m = colors();
    let anchor = anchor_of(l);
    let selected = sel.zip(anchor).is_some_and(|(c, a)| c.selected(a));
    let color = if selected {
        m.fg
    } else if t.is_some() {
        m.fg_muted
    } else {
        m.fg_faint
    };
    let mut g = row().h(line_h());
    for n in numbers {
        g = g.child(number(*n, color));
    }
    if selected {
        g = g.fill(selected_gutter());
    } else if let Some(t) = t {
        g = g.fill(t.gutter);
    }
    match (sel, anchor) {
        (Some(c), Some(a)) => c.bind(g, a),
        _ => g,
    }
}

fn row_fill(r: El, l: &LineView, t: Option<&Tint>, sel: Option<SelCx>) -> El {
    if sel.zip(anchor_of(l)).is_some_and(|(c, a)| c.selected(a)) {
        r.fill(selected_line())
    } else if let Some(t) = t {
        r.fill(t.line)
    } else {
        r
    }
}

fn unified_row(key: &str, l: &LineView, syn: Option<&FileSyntax>, sel: Option<SelCx>) -> El {
    let t = tint(l.kind);
    let mut r = row()
        .key(key)
        .w_full()
        .h(line_h())
        .child(gutter(l, &[l.old, l.new], t.as_ref(), sel))
        .child(sign(l.kind, t.as_ref()))
        .child(code(l, t.as_ref(), syn));
    if let Some(c) = sel {
        r = r.data(c.hit(l));
    }
    row_fill(r, l, t.as_ref(), sel)
}

/// One half of a split row: the old side shows old numbers, the new side new ones.
fn half(key: &str, l: Option<&LineView>, old_side: bool, syn: Option<&FileSyntax>, sel: Option<SelCx>) -> El {
    let m = colors();
    let Some(l) = l else {
        // No line on this side: a quiet filler.
        return row().key(key).w_full().h(line_h()).fill(m.pane);
    };
    let t = tint(l.kind);
    let n = if old_side { l.old } else { l.new };
    let mut h = row()
        .key(key)
        .w_full()
        .h(line_h())
        .child(gutter(l, &[n], t.as_ref(), sel))
        .child(sign(l.kind, t.as_ref()))
        .child(code(l, t.as_ref(), syn));
    if let Some(c) = sel {
        h = h.data(c.hit(l));
    }
    row_fill(h, l, t.as_ref(), sel)
}

#[cfg(test)]
mod tests {
    use super::model::*;
    use crate::state::{FileDiff, FileDiffExt};

    fn three_hunks() -> FileDiff {
        // Gaps: 4 lines on top, 30 between, then a 25-line tail.
        let unified = "@@ -5,2 +5,2 @@\n a\n-b\n+B\n@@ -37,2 +37,3 @@\n c\n+d\n e\n";
        let top = "1\n2\n3\n4";
        let mid: Vec<String> = (7..37).map(|n| n.to_string()).collect();
        let tail: Vec<String> = (40..65).map(|n| n.to_string()).collect();
        FileDiff::new("f.ts", unified).around(&[top, &mid.join("\n"), &tail.join("\n")])
    }

    #[test]
    fn gaps_follow_the_hunks() {
        let p = parsed(&three_hunks());
        assert_eq!(p.gaps, vec![Gap { old: 1, new: 1, len: 4 }, Gap { old: 7, new: 7, len: 30 }, Gap { old: 39, new: 40, len: 25 }]);
        consistent(&p).expect("numbers agree");
        let base = p.base.as_ref().unwrap();
        assert_eq!(base[5], "b", "the old side has the removed line");
        assert_eq!(p.head.as_ref().unwrap()[5], "B");
    }

    #[test]
    fn expanding_steps_twenty_then_all() {
        let p = parsed(&three_hunks());
        let mid = p.gaps[1];
        let r = Revealed::default();
        assert_eq!(mid.hidden(r), 30);
        let r = expand(mid, r, 1, 2, Expand::Up);
        assert_eq!((r, mid.hidden(r)), (Revealed { top: 0, bottom: 20 }, 10), "↑ shows 20 over the hunk below");
        let (top, bottom) = mid.shown(r);
        assert_eq!((top, bottom), (7..7, 17..37));
        let r = expand(mid, r, 1, 2, Expand::Down);
        assert_eq!((r, mid.hidden(r)), (Revealed { top: 10, bottom: 20 }, 0), "↓ shows the last 10 under the hunk above");
        assert_eq!(expand(mid, r, 1, 2, Expand::All), r, "nothing left to show");

        // The top only grows up from the first hunk; the bottom only down from the last.
        let top = p.gaps[0];
        assert_eq!(directions(0, 2), (true, false));
        assert_eq!(expand(top, Revealed::default(), 0, 2, Expand::Down), Revealed { top: 0, bottom: 4 });
        let end = p.gaps[2];
        assert_eq!(directions(2, 2), (false, true));
        let r = expand(end, Revealed::default(), 2, 2, Expand::Up);
        assert_eq!((r, end.hidden(r)), (Revealed { top: 20, bottom: 0 }, 5));
        assert_eq!(end.shown(r).0, 40..60, "the 20 lines under the last hunk");
        let all = expand(end, Revealed::default(), 2, 2, Expand::All);
        assert_eq!(end.hidden(all), 0);
    }

    /// Every mock diff that knows its whole file agrees with its `@@` numbers.
    #[test]
    fn mock_files_agree_with_their_hunks() {
        let mut all: Vec<FileDiff> = crate::mock_guide::pr_1482_files();
        all.extend(crate::mock::changes().into_iter().map(|c| c.diff));
        all.extend(crate::mock::commits().into_iter().flat_map(|c| c.files));
        all.extend(crate::mock::stashes().into_iter().flat_map(|s| s.files));
        all.extend(crate::mock::pull_requests().into_iter().flat_map(|p| p.files));
        let with_head: Vec<&FileDiff> = all.iter().filter(|f| f.head.is_some()).collect();
        assert!(with_head.len() >= 11, "PR #1482's and Changes' files know their whole file");
        for f in with_head {
            consistent(&parsed(f)).unwrap_or_else(|e| panic!("{e}"));
        }
        // The review's anchors stay where the guide points: client.ts:29 is `refund(`.
        let client = parsed(&crate::mock_guide::pr_1482_files()[1]);
        assert!(client.head.as_ref().unwrap()[28].contains("async refund("));
    }

    #[test]
    fn segments_put_expanders_and_revealed_lines_in_order() {
        let p = parsed(&three_hunks());
        let kinds = |segs: &[Seg]| -> String {
            segs.iter()
                .map(|s| match s {
                    Seg::Header(h) => format!("H{h}"),
                    Seg::Sep { gap, hidden, .. } => format!("S{gap}:{hidden}"),
                    Seg::Ctx(l) => format!("{}/{}", l.old.unwrap(), l.new.unwrap()),
                    Seg::Hunk(h) => format!("K{h}"),
                })
                .collect::<Vec<_>>()
                .join(" ")
        };
        assert_eq!(kinds(&segments(&p, &[])), "S0:4 K0 S1:30 K1 S2:25");
        let r = [Revealed { top: 0, bottom: 4 }, Revealed { top: 2, bottom: 1 }, Revealed { top: 25, bottom: 0 }];
        assert_eq!(kinds(&segments(&p, &r)), "1/1 2/2 3/3 4/4 K0 7/7 8/8 S1:27 36/36 K1 39/40 40/41 41/42 42/43 43/44 44/45 45/46 46/47 47/48 48/49 49/50 50/51 51/52 52/53 53/54 54/55 55/56 56/57 57/58 58/59 59/60 60/61 61/62 62/63 63/64");

        // Without the whole file: plain headers, nothing to expand.
        let plain = parsed(&FileDiff::new("f.ts", "@@ -5,2 +5,2 @@\n a\n-b\n+B\n"));
        assert_eq!(kinds(&segments(&plain, &[])), "H0 K0");
    }
}
