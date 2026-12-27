//! What every diff renderer draws from: a file's parsed hunks (cached per diff), the
//! whole file when the diff knows it, and the unchanged ranges ("gaps") around the
//! hunks that expand like GitHub's: 20 lines up or down a step, or all at once.
//!
//! [`segments`] lays a file out as the renderers walk it: `@@` headers, expanders,
//! revealed unchanged lines and hunks, in order.

use std::cell::{OnceCell, RefCell};
use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::rc::Rc;

use rune_kit::diff::{Hunk, Line, LineKind, Side as DSide, parse};

use crate::state::FileDiff;

/// Lines one ↑ / ↓ step reveals.
pub const STEP: u32 = 20;

/// One line as a renderer draws it: a hunk's line, or an unchanged line revealed
/// from a gap.
#[derive(Clone, Copy, Debug)]
pub struct LineView<'a> {
    pub kind: LineKind,
    pub old: Option<u32>,
    pub new: Option<u32>,
    pub text: &'a str,
    /// Word changes (byte ranges of `text`) against the line it pairs with.
    pub changes: &'a [Range<usize>],
}

impl<'a> From<&'a Line> for LineView<'a> {
    fn from(l: &'a Line) -> Self {
        LineView { kind: l.kind, old: l.old, new: l.new, text: &l.text, changes: &l.changes }
    }
}

/// An unchanged range before hunk `i` (the last one: after the last hunk): its first
/// line on each side and its length.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Gap {
    pub old: u32,
    pub new: u32,
    pub len: u32,
}

/// How much of a gap is on show: lines at its top (under the hunk above) and at its
/// bottom (over the hunk below).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Revealed {
    pub top: u32,
    pub bottom: u32,
}

/// One press on an expander.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Expand {
    /// ↑: more lines above the hunk below.
    Up,
    /// ↓: more lines below the hunk above.
    Down,
    All,
}

impl Gap {
    /// Lines still hidden.
    pub fn hidden(&self, r: Revealed) -> u32 {
        self.len.saturating_sub(r.top.saturating_add(r.bottom))
    }

    /// New-side numbers of the revealed lines: `(top, bottom)`.
    pub fn shown(&self, r: Revealed) -> (Range<u32>, Range<u32>) {
        let top = r.top.min(self.len);
        let bottom = r.bottom.min(self.len - top);
        let end = self.new + self.len;
        (self.new..self.new + top, end - bottom..end)
    }

    /// The old-side number of new-side line `new` in this gap.
    pub fn old_of(&self, new: u32) -> u32 {
        self.old + (new - self.new)
    }
}

/// Which ways gap `gap` of a file with `hunks` hunks opens: `(up, down)`. The top of
/// the file only grows up from the first hunk, the bottom only down from the last.
pub fn directions(gap: usize, hunks: usize) -> (bool, bool) {
    (gap < hunks, gap > 0)
}

/// `r` after one press of `how` on gap `gap` (of a file with `hunks` hunks).
pub fn expand(g: Gap, r: Revealed, gap: usize, hunks: usize, how: Expand) -> Revealed {
    let hidden = g.hidden(r);
    if hidden == 0 {
        return r;
    }
    let step = hidden.min(STEP);
    let (up, down) = directions(gap, hunks);
    match how {
        Expand::All => Revealed { top: r.top + hidden, ..r },
        Expand::Up if up => Revealed { bottom: r.bottom + step, ..r },
        Expand::Down if down => Revealed { top: r.top + step, ..r },
        // The one way this edge opens.
        Expand::Up => Revealed { top: r.top + step, ..r },
        Expand::Down => Revealed { bottom: r.bottom + step, ..r },
    }
}

// ---------------------------------------------------------------------------
// Parsed files

/// A file's diff as the renderers use it.
pub struct Parsed {
    /// Stable for this diff's text: keys its expand state.
    pub id: u64,
    pub path: String,
    pub hunks: Vec<Hunk>,
    /// The whole file after the change, by line, when known.
    pub head: Option<Vec<String>>,
    /// The whole file before the change, by line, when known.
    pub base: Option<Vec<String>>,
    /// `hunks.len() + 1` gaps when the whole file is known, else none.
    pub gaps: Vec<Gap>,
    pub(super) syntax: OnceCell<Option<super::syntax::FileSyntax>>,
}

impl Parsed {
    /// Whether its unchanged ranges can be expanded.
    pub fn expandable(&self) -> bool {
        !self.gaps.is_empty()
    }

    /// An unchanged line of gap `gap`, by its new-side number.
    pub fn gap_line(&self, gap: usize, new: u32) -> Option<LineView<'_>> {
        let g = self.gaps.get(gap)?;
        let text = self.head.as_ref()?.get(new.checked_sub(1)? as usize)?;
        Some(LineView { kind: LineKind::Context, old: Some(g.old_of(new)), new: Some(new), text, changes: &[] })
    }
}

thread_local! {
    /// Parsed diffs by id (mock diffs are few and immutable), and the theme generation
    /// their syntax colours were made under.
    static CACHE: RefCell<(u64, HashMap<u64, Rc<Parsed>>)> = RefCell::new((0, HashMap::new()));
}

/// Summary of the thread-local parsed diff cache (for the profiler inspector).
#[derive(Clone, Copy, Debug, Default)]
pub struct CacheInfo {
    pub entries: usize,
    pub total_hunks: usize,
    pub syntax_built: usize,
}

pub fn cache_info() -> CacheInfo {
    CACHE.with(|c| {
        let map = &c.borrow().1;
        let mut total_hunks = 0;
        let mut syntax_built = 0;
        for p in map.values() {
            total_hunks += p.hunks.len();
            if p.syntax.get().is_some() {
                syntax_built += 1;
            }
        }
        CacheInfo { entries: map.len(), total_hunks, syntax_built }
    })
}

/// Whether `diff` is currently in the parsed cache (and whether its syntax has been built).
pub fn cache_probe(diff: &FileDiff) -> (bool, bool) {
    let id = file_id(diff);
    CACHE.with(|c| {
        c.borrow()
            .1
            .get(&id)
            .map_or((false, false), |p| (true, p.syntax.get().is_some()))
    })
}

/// A new checkout, snapshot or history selection invalidates the previous
/// patch set. Retaining parsed syntax for every visited commit is unbounded.
pub fn clear_cache_with_reason(reason: &str) {
    let evicted = CACHE.with(|c| {
        let mut c = c.borrow_mut();
        let n = c.1.len();
        c.1.clear();
        n
    });
    crate::profiler::record_cache_clear(reason, evicted);
}

/// The id [`parsed`] gives `diff`.
pub fn file_id(diff: &FileDiff) -> u64 {
    let mut h = DefaultHasher::new();
    (&diff.path, &diff.unified, diff.head.as_deref()).hash(&mut h);
    h.finish()
}

/// The diff parsed, once per distinct text.
pub fn parsed(diff: &FileDiff) -> Rc<Parsed> {
    let id = file_id(diff);
    let generation = crate::theme::generation();
    let hit = CACHE.with(|c| {
        let mut c = c.borrow_mut();
        // A new theme: drop the syntax colours made for the old one.
        if c.0 != generation {
            let evicted = c.1.len();
            *c = (generation, HashMap::new());
            if evicted > 0 {
                crate::profiler::record_cache_clear("theme generation changed", evicted);
            }
        }
        c.1.get(&id).cloned()
    });
    if let Some(p) = hit {
        crate::profiler::record_diff_parse(&diff.path, true, 0.0, p.hunks.len(), 0, diff.unified.len());
        return p;
    }
    let start = crate::profiler::is_recording().then(std::time::Instant::now);
    let hunks = parse_hunks(&diff.path, &diff.unified);
    let head: Option<Vec<String>> = diff.head.as_deref().map(|h| split_lines(h));
    let gaps = head.as_ref().map(|h| gaps(&hunks, h.len() as u32)).unwrap_or_default();
    let base = head.as_ref().map(|h| base_lines(&hunks, &gaps, h));
    if let Some(start) = start {
        let ms = start.elapsed().as_secs_f64() * 1000.0;
        let line_count: usize = hunks.iter().map(|h| h.lines.len()).sum();
        crate::profiler::record_diff_parse(&diff.path, false, ms, hunks.len(), line_count, diff.unified.len());
    }
    let p = Rc::new(Parsed { id, path: diff.path.clone(), hunks, head, base, gaps, syntax: OnceCell::new() });
    CACHE.with(|c| c.borrow_mut().1.insert(id, p.clone()));
    p
}

/// The unchanged ranges of a file with `head_len` lines after the change.
pub fn gaps(hunks: &[Hunk], head_len: u32) -> Vec<Gap> {
    let mut out = Vec::with_capacity(hunks.len() + 1);
    let (mut old, mut new) = (1, 1);
    for h in hunks {
        let end = h.first(DSide::New);
        out.push(Gap { old, new, len: end.saturating_sub(new) });
        old = h.first(DSide::Old) + h.old_count;
        new = h.first(DSide::New) + h.new_count;
    }
    out.push(Gap { old, new, len: (head_len + 1).saturating_sub(new) });
    out
}

fn base_lines(hunks: &[Hunk], gaps: &[Gap], head: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    // A gap never reaches past the end of `head`, whatever the hunk headers claim.
    let take = |g: &Gap, out: &mut Vec<String>| {
        let end = (g.new as usize).saturating_add(g.len as usize).min(head.len() + 1);
        for n in g.new as usize..end {
            out.push(n.checked_sub(1).and_then(|i| head.get(i)).cloned().unwrap_or_default());
        }
    };
    for (h, g) in hunks.iter().zip(gaps) {
        take(g, &mut out);
        out.extend(h.lines.iter().filter(|l| l.kind != LineKind::Added).map(|l| l.text.clone()));
    }
    if let Some(g) = gaps.last() {
        take(g, &mut out);
    }
    out
}

/// The whole file before the change, when the diff knows the file.
pub fn base_of(diff: &FileDiff) -> Option<String> {
    parsed(diff).base.as_ref().map(|b| join_lines(b))
}

/// The file `around` + the hunks' new-side lines make (see `FileDiff::around`).
pub fn assemble_head(unified: &str, around: &[&str]) -> String {
    let hunks = parse_hunks("file", unified);
    let mut out: Vec<String> = Vec::new();
    let piece = |i: usize| around.get(i).map(|s| split_lines(s)).unwrap_or_default();
    for (i, h) in hunks.iter().enumerate() {
        out.extend(piece(i));
        out.extend(h.lines.iter().filter(|l| l.kind != LineKind::Removed).map(|l| l.text.clone()));
    }
    out.extend(piece(hunks.len()));
    join_lines(&out)
}

/// Whole lines of `s`: `""` is none, `"\n"` one empty line, a final newline optional.
fn split_lines(s: &str) -> Vec<String> {
    if s.is_empty() {
        return Vec::new();
    }
    s.strip_suffix('\n').unwrap_or(s).split('\n').map(str::to_owned).collect()
}

fn join_lines(lines: &[String]) -> String {
    let mut s = lines.join("\n");
    if !lines.is_empty() {
        s.push('\n');
    }
    s
}

/// Whether the hunks' `@@` numbers agree with the file: every gap the same length on
/// both sides. (Mock diffs are hand-written; a test holds them to this.)
#[cfg(test)]
pub fn consistent(p: &Parsed) -> Result<(), String> {
    for (i, h) in p.hunks.iter().enumerate() {
        let g = p.gaps[i];
        let old_end = h.first(DSide::Old);
        if g.old + g.len != old_end {
            return Err(format!("{}: gap {i} is {} lines on the new side but {} on the old", p.path, g.len, old_end.saturating_sub(g.old)));
        }
    }
    let head = p.head.as_ref().ok_or("no head")?;
    for h in &p.hunks {
        for l in &h.lines {
            if let Some(n) = l.new
                && head.get(n as usize - 1) != Some(&l.text)
            {
                return Err(format!("{}: head line {n} is not the hunk's", p.path));
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Layout

/// One piece of a file's diff, in drawing order.
#[derive(Clone, Copy, Debug)]
pub enum Seg<'a> {
    /// Hunk `h`'s plain `@@` header: nothing above it to expand.
    Header(usize),
    /// The expander of gap `gap`: lines still hidden, which ways it opens, and the
    /// hunk below it (whose `@@` header it carries) unless it is the file's end.
    Sep { gap: usize, hidden: u32, up: bool, down: bool, hunk: Option<usize> },
    /// An unchanged line revealed from a gap.
    Ctx(LineView<'a>),
    /// Hunk `h`'s lines.
    Hunk(usize),
}

/// `p` laid out with `revealed` (per gap; missing ones are closed).
pub fn segments<'a>(p: &'a Parsed, revealed: &[Revealed]) -> Vec<Seg<'a>> {
    let n = p.hunks.len();
    let mut out = Vec::new();
    if !p.expandable() {
        for h in 0..n {
            out.push(Seg::Header(h));
            out.push(Seg::Hunk(h));
        }
        return out;
    }
    for (gi, g) in p.gaps.iter().enumerate() {
        let r = revealed.get(gi).copied().unwrap_or_default();
        let (top, bottom) = g.shown(r);
        out.extend(top.filter_map(|l| p.gap_line(gi, l)).map(Seg::Ctx));
        let hidden = g.hidden(r);
        if hidden > 0 {
            let (up, down) = directions(gi, n);
            out.push(Seg::Sep { gap: gi, hidden, up, down, hunk: (gi < n).then_some(gi) });
        } else if gi < n && g.len == 0 {
            out.push(Seg::Header(gi));
        }
        out.extend(bottom.filter_map(|l| p.gap_line(gi, l)).map(Seg::Ctx));
        if gi < n {
            out.push(Seg::Hunk(gi));
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Parsing hand-written hunks

fn parse_hunks(path: &str, unified: &str) -> Vec<Hunk> {
    let patch = to_patch(path, unified);
    parse(&patch).into_iter().next().map(|f| f.hunks).unwrap_or_default()
}

/// A full patch for one hunk-only diff text: adds the `---`/`+++` header, turns blank
/// lines into empty context lines and recounts each `@@` header from its body, so
/// hand-written mock hunks always parse completely.
fn to_patch(path: &str, hunks: &str) -> String {
    let mut out = format!("--- a/{path}\n+++ b/{path}\n");
    let lines: Vec<&str> = hunks.trim_end_matches('\n').lines().collect();
    let mut i = 0;
    while i < lines.len() {
        let l = lines[i];
        if !l.starts_with("@@") {
            i += 1;
            continue;
        }
        let end = lines[i + 1..].iter().position(|l| l.starts_with("@@")).map_or(lines.len(), |p| i + 1 + p);
        let body: Vec<String> =
            lines[i + 1..end].iter().map(|b| if b.is_empty() { " ".to_owned() } else { (*b).to_owned() }).collect();
        let old = body.iter().filter(|b| b.starts_with(' ') || b.starts_with('-')).count();
        let new = body.iter().filter(|b| b.starts_with(' ') || b.starts_with('+')).count();
        let (old_start, new_start, section) = header_starts(l);
        out.push_str(&format!("@@ -{old_start},{old} +{new_start},{new} @@{section}\n"));
        for b in body {
            out.push_str(&b);
            out.push('\n');
        }
        i = end;
    }
    out
}

/// `(old_start, new_start, " section")` from an `@@ -a,b +c,d @@ section` line.
fn header_starts(h: &str) -> (u32, u32, String) {
    let inner = h.trim_start_matches('@').trim_start();
    let close = inner.find("@@").unwrap_or(inner.len());
    let section = inner[close..].trim_start_matches('@').to_owned();
    let (mut old, mut new) = (0, 0);
    for part in inner[..close].split_whitespace() {
        let n = |p: &str| p[1..].split(',').next().and_then(|v| v.parse().ok()).unwrap_or(0);
        if part.starts_with('-') {
            old = n(part);
        } else if part.starts_with('+') {
            new = n(part);
        }
    }
    (old, new, section)
}
