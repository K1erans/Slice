//! The AutoWiki's Markdown: a small dialect parsed into blocks and drawn with Slice's
//! type scale.
//!
//! Blocks: `#`–`###` headings, paragraphs, `-`/`*` bullets and `1.` numbered lists
//! (nested by indenting two spaces), fenced code with a language (highlighted by the
//! shared diff highlighter, `views::diff::syntax`), `>` quotes, pipe tables and `---`.
//! Inline: `**bold**`, `*italic*`, `` `code` ``, `[text](url)` and `[[Page name]]` /
//! `[[Page name|text]]` links between pages. A link to a page that doesn't exist is drawn
//! in amber; pressing it offers to create the page (see `autowiki::open_link`).
//!
//! `[^id]` marks the source a statement rests on. [`render_cited`] draws it as a small number when the page has that
//! source ([`Cites`]) and as typed when it hasn't. What takes text out of a page (the contents rail, search) leaves the
//! first kind out with [`without`], and a link's name leaves out both.

use std::ops::Range;

use rune::{El, Link, LinkPaint, Span, SpanBox, Tx, col, row, text};
use rune_kit::{IconButton, IconButtonVariant, Kit};

use slice_core::wiki::text as wiki_text;

use crate::icons;
use crate::state::State;
use crate::theme::{self, colors, size, ty};
use crate::views::diff::syntax;

// ---------------------------------------------------------------------------
// Blocks

#[derive(Clone, Debug, PartialEq)]
pub enum Block {
    /// `#` is 1. The page title is its own H1, so a body `#` draws one step down.
    Heading { level: u8, text: String },
    Para(String),
    List(Vec<Item>),
    /// Fenced code: its language tag ("" when none) and lines.
    Code { lang: String, lines: Vec<String> },
    Quote(String),
    Table { head: Vec<String>, rows: Vec<Vec<String>> },
    Rule,
}

/// One list item: nesting depth (0 at the margin), its marker ("•" or "3.") and text.
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub depth: usize,
    pub marker: String,
    pub text: String,
}

/// `src` as blocks.
pub fn parse(src: &str) -> Vec<Block> {
    let lines: Vec<&str> = src.lines().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        let t = line.trim();
        if t.is_empty() {
            i += 1;
        } else if let Some(lang) = t.strip_prefix("```") {
            let lang = lang.trim().to_owned();
            let mut code = Vec::new();
            i += 1;
            while i < lines.len() && !lines[i].trim_start().starts_with("```") {
                code.push(lines[i].to_owned());
                i += 1;
            }
            i += 1; // the closing fence (or the end)
            out.push(Block::Code { lang, lines: code });
        } else if let Some((level, title)) = heading(t) {
            out.push(Block::Heading { level, text: title.to_owned() });
            i += 1;
        } else if is_rule(t) {
            out.push(Block::Rule);
            i += 1;
        } else if t.starts_with('>') {
            let mut parts = Vec::new();
            while i < lines.len() && lines[i].trim_start().starts_with('>') {
                parts.push(lines[i].trim_start()[1..].trim().to_owned());
                i += 1;
            }
            out.push(Block::Quote(parts.join(" ")));
        } else if t.starts_with('|') && lines.get(i + 1).is_some_and(|n| is_table_rule(n.trim())) {
            let head = cells(t);
            let mut rows = Vec::new();
            i += 2;
            while i < lines.len() && lines[i].trim().starts_with('|') {
                rows.push(cells(lines[i].trim()));
                i += 1;
            }
            out.push(Block::Table { head, rows });
        } else if list_marker(line).is_some() {
            let mut items: Vec<Item> = Vec::new();
            while i < lines.len() && !lines[i].trim().is_empty() {
                match list_marker(lines[i]) {
                    Some((depth, marker, rest)) => items.push(Item { depth, marker, text: rest.to_owned() }),
                    // A wrapped line continues the item above unless it starts another block.
                    None => {
                        if starts_block(&lines, i) {
                            break;
                        }
                        if let Some(last) = items.last_mut() {
                            last.text.push(' ');
                            last.text.push_str(lines[i].trim());
                        }
                    }
                }
                i += 1;
            }
            out.push(Block::List(items));
        } else {
            let mut parts = Vec::new();
            while i < lines.len() {
                let l = lines[i].trim();
                if starts_block(&lines, i) || list_marker(lines[i]).is_some() {
                    break;
                }
                parts.push(l.to_owned());
                i += 1;
            }
            out.push(Block::Para(parts.join(" ")));
        }
    }
    out
}

fn starts_block(lines: &[&str], i: usize) -> bool {
    let l = lines[i].trim();
    l.is_empty()
        || l.starts_with("```")
        || heading(l).is_some()
        || l.starts_with('>')
        || is_rule(l)
        || (l.starts_with('|') && lines.get(i + 1).is_some_and(|n| is_table_rule(n.trim())))
}

fn heading(t: &str) -> Option<(u8, &str)> {
    let hashes = t.chars().take_while(|&c| c == '#').count();
    if (1..=6).contains(&hashes) && t[hashes..].starts_with(' ') {
        Some((hashes as u8, t[hashes..].trim()))
    } else {
        None
    }
}

fn is_rule(t: &str) -> bool {
    t.len() >= 3 && (t.chars().all(|c| c == '-') || t.chars().all(|c| c == '*'))
}

fn is_table_rule(t: &str) -> bool {
    t.starts_with('|') && t.contains('-') && t.chars().all(|c| matches!(c, '|' | '-' | ':' | ' '))
}

/// `(depth, marker, text)` when `line` starts a list item.
fn list_marker(line: &str) -> Option<(usize, String, &str)> {
    let indent = line.len() - line.trim_start().len();
    let t = line.trim_start();
    let depth = indent / 2;
    for b in ["- ", "* ", "+ "] {
        if let Some(rest) = t.strip_prefix(b) {
            return Some((depth, "•".into(), rest.trim()));
        }
    }
    let digits = t.chars().take_while(char::is_ascii_digit).count();
    if (1..=3).contains(&digits) && t[digits..].starts_with(". ") {
        return Some((depth, t[..=digits].to_owned(), t[digits + 2..].trim()));
    }
    None
}

/// A table row's cells. A `|` inside `[[…]]` or `` `…` `` belongs to the cell.
fn cells(t: &str) -> Vec<String> {
    let inner = t.trim().trim_start_matches('|');
    let inner = inner.strip_suffix('|').unwrap_or(inner);
    let mut out = Vec::new();
    let mut cur = String::new();
    let (mut links, mut code) = (0usize, false);
    let b = inner.as_bytes();
    let mut i = 0;
    while i < b.len() {
        let rest = &inner[i..];
        if !code && rest.starts_with("[[") {
            links += 1;
            cur.push_str("[[");
            i += 2;
            continue;
        }
        if !code && links > 0 && rest.starts_with("]]") {
            links -= 1;
            cur.push_str("]]");
            i += 2;
            continue;
        }
        let ch = rest.chars().next().unwrap_or(' ');
        if ch == '`' {
            code = !code;
        }
        if ch == '|' && links == 0 && !code {
            out.push(cur.trim().to_owned());
            cur.clear();
        } else {
            cur.push(ch);
        }
        i += ch.len_utf8();
    }
    out.push(cur.trim().to_owned());
    out
}

/// Every heading of `src`: `(level, text)` in order, as [`Block::Heading`] has them, without the markers `known` knows.
pub fn headings(src: &str, known: impl Fn(&str) -> bool) -> Vec<(u8, String)> {
    parse(src)
        .into_iter()
        .filter_map(|b| match b {
            Block::Heading { level, text } => Some((level, inline(&without(&text, &known)).text)),
            _ => None,
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Inline

/// Where a link goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    /// Another page, by the name written in the link.
    Page(String),
    Url(String),
}

impl Target {
    /// The id the text's `on_link` reports.
    pub fn id(&self) -> String {
        match self {
            Target::Page(p) => format!("page:{p}"),
            Target::Url(u) => format!("url:{u}"),
        }
    }

    pub fn from_id(id: &str) -> Option<Target> {
        if let Some(p) = id.strip_prefix("page:") {
            Some(Target::Page(p.to_owned()))
        } else {
            id.strip_prefix("url:").map(|u| Target::Url(u.to_owned()))
        }
    }
}

/// How a styled range looks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Style {
    Bold,
    Italic,
    Code,
}

/// A line of inline Markdown with its marks removed: styled ranges and links over
/// `text` (byte ranges).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Inline {
    pub text: String,
    pub styles: Vec<(Range<usize>, Style)>,
    pub links: Vec<(Range<usize>, Target)>,
    /// The source numbers, by their place in [`Cites`].
    pub cites: Vec<(Range<usize>, usize)>,
}

/// Parse inline marks. Unclosed marks and source markers are kept as typed.
pub fn inline(src: &str) -> Inline {
    inline_cited(src, &Cites::default())
}

/// [`inline`], with the markers of `cites` as numbers.
pub fn inline_cited(src: &str, cites: &Cites) -> Inline {
    let mut out = Inline::default();
    let (mut pages, mut labels, mut urls) = (Ahead::new("]]"), Ahead::new("]("), Ahead::new(")"));
    let (mut bold, mut italic): (Option<usize>, Option<usize>) = (None, None);
    let mut i = 0;
    while i < src.len() {
        let rest = &src[i..];
        if let Some(body) = rest.strip_prefix('`')
            && let Some(end) = body.find('`')
        {
            let at = out.text.len();
            out.text.push_str(&body[..end]);
            out.styles.push((at..out.text.len(), Style::Code));
            i += end + 2;
        } else if let Some((id, len)) = marker(rest) {
            match cites.place(id) {
                None => out.text.push_str(&rest[..len]),
                Some(n) => {
                    out.close_up(bold.max(italic).unwrap_or(0));
                    // Two numbers in a row need something between them.
                    if out.cites.last().is_some_and(|(r, _)| r.end == out.text.len()) {
                        out.text.push('\u{2009}');
                    }
                    let at = out.text.len();
                    out.text.push_str(&superscript(n + 1));
                    out.cites.push((at..out.text.len(), n));
                }
            }
            i += len;
        } else if let Some(body) = rest.strip_prefix("[[")
            && let Some(end) = link_end(src, i + 2, &mut pages)
        {
            let inner = wiki_text::plain(&body[..end]);
            let (page, label) = match inner.split_once('|') {
                Some((p, l)) => (p.trim(), l.trim()),
                None => (inner.trim(), inner.trim()),
            };
            let at = out.text.len();
            out.text.push_str(label);
            out.links.push((at..out.text.len(), Target::Page(page.to_owned())));
            i += end + 4;
        } else if rest.starts_with('[')
            && let Some(close) = labels.after(src, i + 1)
            && let Some(end) = urls.after(src, close + 2)
        {
            let at = out.text.len();
            out.text.push_str(&src[i + 1..close]);
            out.links.push((at..out.text.len(), Target::Url(src[close + 2..end].to_owned())));
            i = end + 1;
        } else if rest.starts_with("**") {
            match bold.take() {
                Some(start) => out.styles.push((start..out.text.len(), Style::Bold)),
                None if src[i + 2..].contains("**") => bold = Some(out.text.len()),
                None => out.text.push_str("**"),
            }
            i += 2;
        } else if rest.starts_with('*') && (italic.is_some() || opens_italic(src, i)) {
            match italic.take() {
                Some(start) => out.styles.push((start..out.text.len(), Style::Italic)),
                None => italic = Some(out.text.len()),
            }
            i += 1;
        } else {
            let ch = rest.chars().next().unwrap_or(' ');
            out.text.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

impl Inline {
    /// A marker belongs to the word before it, whatever space was typed between them. `open`: where a style that
    /// isn't closed yet starts.
    fn close_up(&mut self, open: usize) {
        let end = self.text.trim_end_matches(' ').len();
        // Each was added when it ended, so the last ends last.
        let styled = self.styles.last().map_or(0, |(r, _)| r.end);
        let linked = self.links.last().map_or(0, |(r, _)| r.end);
        self.text.truncate(end.max(styled).max(linked).max(open));
    }

    /// Where the first word with more than [`MARKS_IN_A_WORD`] has one too many; the text's length when none has.
    fn plain_from(&self) -> usize {
        let styles = self.styles.iter().map(|(r, _)| r.start);
        let links = self.links.iter().map(|(r, _)| r.start);
        let mut starts: Vec<usize> = styles.chain(links).chain(self.cites.iter().map(|(r, _)| r.start)).collect();
        starts.sort_unstable();
        let (mut in_word, mut last) = (0, 0);
        for at in starts {
            if self.text[last..at].contains(char::is_whitespace) {
                in_word = 0;
            }
            in_word += 1;
            if in_word > MARKS_IN_A_WORD {
                return at;
            }
            last = at;
        }
        self.text.len()
    }
}

/// The id and length of the source marker `text` starts with.
fn marker(text: &str) -> Option<(&str, usize)> {
    wiki_text::marker(text).map(|id| (id, id.len() + 3))
}

/// `text` (no code blocks) without the source markers `known` knows.
pub fn without(text: &str, known: impl Fn(&str) -> bool) -> String {
    wiki_text::map_markers(text, |id| (!known(id)).then(|| id.to_owned()))
}

/// Where a sign comes next in a text that is read from front to back. It remembers what it found: looking for the end
/// of every bracket anew takes seconds on a long page of brackets, and pages are drawn on the interface thread.
struct Ahead {
    sign: &'static str,
    /// The last place looked up; the text's length when there was none.
    next: Option<usize>,
}

impl Ahead {
    fn new(sign: &'static str) -> Ahead {
        Ahead { sign, next: None }
    }

    /// The first one in `src` at `from` or later. `from` never goes back.
    fn after(&mut self, src: &str, from: usize) -> Option<usize> {
        let next = match self.next {
            Some(next) if next >= from => next,
            _ => src[from..].find(self.sign).map_or(src.len(), |n| from + n),
        };
        self.next = Some(next);
        (next < src.len()).then_some(next)
    }
}

/// How many characters a `[[link]]` has at most, as `slice_core::wiki::text` reads it.
const LINK_CHARS: usize = 200;

/// The length of the link whose text starts at `from` in `src`, after its `[[`. The bracket that ends a marker isn't
/// part of the `]]`.
fn link_end(src: &str, from: usize, ends: &mut Ahead) -> Option<usize> {
    let first = ends.after(src, from)?;
    if first - from > LINK_CHARS * 4 {
        return None;
    }
    let body = &src[from..];
    let mut i = 0;
    for _ in 0..=LINK_CHARS {
        if let Some((_, len)) = marker(&body[i..]) {
            i += len;
        } else if body[i..].starts_with("]]") {
            return Some(i);
        } else {
            i += body[i..].chars().next()?.len_utf8();
        }
    }
    None
}

/// 12 as "¹²".
fn superscript(n: usize) -> String {
    const DIGITS: [char; 10] = ['⁰', '¹', '²', '³', '⁴', '⁵', '⁶', '⁷', '⁸', '⁹'];
    n.to_string().bytes().map(|b| DIGITS[usize::from(b - b'0')]).collect()
}

/// The sources a page's text cites, numbered from 1 in the order they first appear in it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Cites {
    list: Vec<Cite>,
    /// The text has more than [`NUMBERS`] numbers.
    crowded: bool,
}

/// A page with more numbers than this draws them as plain text: laying one out as a link takes a tenth of a millisecond.
const NUMBERS: usize = 500;

/// More styles, links and numbers than this in one word are drawn plain, with all that follows: the time Rune takes
/// for a word grows with their cube.
const MARKS_IN_A_WORD: usize = 24;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cite {
    /// As the markers spell it.
    pub id: String,
    /// What it is, in a few words, for whoever points at a number.
    pub what: String,
}

impl Cites {
    /// The markers in `src` that `what` knows.
    pub fn of(src: &str, what: impl Fn(&str) -> Option<String>) -> Cites {
        let mut out = Cites::default();
        let mut numbers = 0;
        for t in parse(src).into_iter().flat_map(texts) {
            let (mut i, mut pages) = (0, Ahead::new("]]"));
            while i < t.len() {
                let rest = &t[i..];
                if let Some(body) = rest.strip_prefix('`')
                    && let Some(end) = body.find('`')
                {
                    i += end + 2;
                } else if rest.starts_with("[[")
                    && let Some(end) = link_end(&t, i + 2, &mut pages)
                {
                    i += end + 4;
                } else if let Some((id, len)) = marker(rest) {
                    if out.place(id).is_none()
                        && let Some(what) = what(id)
                    {
                        out.list.push(Cite { id: id.to_owned(), what });
                    }
                    numbers += usize::from(out.place(id).is_some());
                    i += len;
                } else {
                    i += rest.chars().next().map_or(1, char::len_utf8);
                }
            }
        }
        out.crowded = numbers > NUMBERS;
        out
    }

    /// In the order of their numbers.
    pub fn ids(&self) -> impl Iterator<Item = &str> {
        self.list.iter().map(|c| c.id.as_str())
    }

    fn place(&self, id: &str) -> Option<usize> {
        self.list.iter().position(|c| c.id == id)
    }
}

/// The source a pressed number stands for, from the id the text's `on_link` reports.
pub fn cited(link: &str) -> Option<&str> {
    link.strip_prefix("source:")
}

/// A `*` opens italics when a word follows it and a closing `*` comes later.
fn opens_italic(src: &str, i: usize) -> bool {
    let after = &src[i + 1..];
    after.chars().next().is_some_and(|c| !c.is_whitespace() && c != '*') && after.contains('*')
}

/// Every `[[Page]]` named in `src`, in order (duplicates kept).
pub fn page_links(src: &str) -> Vec<String> {
    let mut out = Vec::new();
    for t in parse(src).into_iter().flat_map(texts) {
        out.extend(inline(&t).links.into_iter().filter_map(|(_, target)| match target {
            Target::Page(p) => Some(p),
            Target::Url(_) => None,
        }));
    }
    out
}

/// The pieces of `block` that hold inline Markdown, in reading order.
fn texts(block: Block) -> Vec<String> {
    match block {
        Block::Heading { text, .. } | Block::Para(text) | Block::Quote(text) => vec![text],
        Block::List(items) => items.into_iter().map(|i| i.text).collect(),
        Block::Table { head, rows } => head.into_iter().chain(rows.into_iter().flatten()).collect(),
        Block::Code { .. } | Block::Rule => Vec::new(),
    }
}

// ---------------------------------------------------------------------------
// Drawing

/// What a page link resolves to, for its look.
pub type Exists<'a> = &'a dyn Fn(&str) -> bool;

/// What a pressed link does with its id.
pub type OnLink = fn(&mut State, &str, &mut Tx);

/// What the links and markers in a page's text lead to.
#[derive(Clone, Copy)]
pub struct Links<'a> {
    pub exists: Exists<'a>,
    pub cites: &'a Cites,
    pub on_link: OnLink,
}

/// `src` drawn as a column of blocks. `key` prefixes every child key (headings are
/// `{key}/h/{n}`, which the contents rail scrolls to). `on_link` gets a [`Target::id`], or
/// what [`cited`] reads.
pub fn render_cited(key: &str, src: &str, links: Links, k: &Kit) -> El {
    let mut c = col().key(key.to_owned()).w_full().min_w(0.0).gap(14.0);
    let mut heading_n = 0;
    for (bi, b) in parse(src).iter().enumerate() {
        let bk = format!("{key}/b{bi}");
        let e = match b {
            Block::Heading { level, text: t } => {
                let e = heading_el(&format!("{key}/h/{heading_n}"), *level, t, links);
                heading_n += 1;
                e
            }
            Block::Para(t) => rich(&inline_cited(t, links.cites), ty::BODY, colors().fg, links).key(bk),
            Block::List(items) => list_el(&bk, items, links),
            Block::Code { lang, lines } => code_el(&bk, lang, lines, k),
            Block::Quote(t) => quote_el(&bk, t, links),
            Block::Table { head, rows } => table_el(&bk, head, rows, links),
            Block::Rule => rune_kit::Divider::horizontal().build(k).key(bk),
        };
        c = c.child(e);
    }
    c
}

/// The heading that line `line` of a page stands under, or is. Lines count from 1.
pub fn section(page: &[String], line: usize) -> Option<String> {
    let (mut code, mut last) = (false, None);
    for l in page.iter().take(line).map(|l| l.trim()) {
        if l.starts_with("```") {
            code = !code;
        } else if let (false, Some((_, title))) = (code, heading(l)) {
            last = Some(title);
        }
    }
    last.map(|title| inline(&without(title, |_| true)).text)
}

/// Inline Markdown as one wrapping, selectable text with its marks and links.
pub fn rich(inl: &Inline, font: rune::tok::TextStyle, color: rune::Color, links: Links) -> El {
    let m = colors();
    let plain_from = inl.plain_from();
    let mut spans: Vec<Span> = inl
        .styles
        .iter()
        .filter(|(r, _)| r.start < plain_from)
        .map(|(r, st)| match st {
            Style::Bold => Span::new(r.start, r.end).weight(600.0).color(m.fg),
            Style::Italic => Span::new(r.start, r.end).italic(),
            Style::Code => Span::new(r.start, r.end).mono().size((font.size - 1.5).max(11.0)).color(m.fg),
        })
        .collect();
    // The chip's sides take room of their own, so it doesn't run into the words around it.
    let chip = SpanBox::new().bg(m.muted).pad(3.0).radius(4.0);
    let chips = inl.styles.iter().filter(|(r, st)| *st == Style::Code && r.start < plain_from);
    let chips = chips.map(|(r, _)| (r.clone(), chip));
    let mut e = text(inl.text.clone()).font(font).color(color).wrap().selectable(true).span_boxes(chips);
    for (r, target) in inl.links.iter().filter(|(r, _)| r.start < plain_from) {
        let label = &inl.text[r.clone()];
        let link = Link::new(r.clone(), target.id());
        let (span, link) = match target {
            Target::Page(p) if (links.exists)(p) => (
                Span::new(r.start, r.end).color(m.fg).underline(m.fg_faint),
                link.hover(LinkPaint::new().underline(m.fg).bg(m.hover)).help(format!("Open {p}")),
            ),
            Target::Page(p) => (
                Span::new(r.start, r.end).color(m.warning).underline(theme::tint(m.bg, m.warning, 0.5)),
                link.hover(LinkPaint::new().underline(m.warning).bg(m.hover))
                    .label(format!("{label} (page not written yet)"))
                    .help(format!("No page named “{p}” yet. Click to create it.")),
            ),
            Target::Url(u) => (
                Span::new(r.start, r.end).color(m.fg).underline(m.fg_faint),
                link.href(u.clone()).hover(LinkPaint::new().underline(m.fg).bg(m.hover)).help(u.clone()),
            ),
        };
        spans.push(span);
        e = e.link(link);
    }
    if !inl.cites.is_empty() {
        // The larger digits mustn't push their line down.
        e = e.line_height_mode(rune::text::LineHeightMode::Absolute);
    }
    for (r, n) in inl.cites.iter().filter(|(r, _)| r.start < plain_from && !links.cites.crowded) {
        let cite = &links.cites.list[*n];
        // The digits are drawn small and raised: at the text's own size they are too small to read or to hit.
        spans.push(Span::new(r.start, r.end).color(m.fg_muted).size(font.size * 1.35));
        e = e.link(
            Link::new(r.clone(), format!("source:{}", cite.id))
                .hover(LinkPaint::new().color(m.fg).bg(m.hover))
                .label(format!("Source {}: {}", n + 1, cite.what))
                .help(cite.what.clone()),
        );
    }
    if !spans.is_empty() {
        e = e.spans(spans);
    }
    if !inl.links.is_empty() || !inl.cites.is_empty() {
        let on_link = links.on_link;
        e = e.on_link(move |s: &mut State, id: &str, tx: &mut Tx| on_link(s, id, tx));
    }
    e
}

fn heading_el(key: &str, level: u8, t: &str, links: Links) -> El {
    let m = colors();
    let font = match level {
        1 => ty::TITLE,
        2 => ty::H2,
        3 => ty::ROW_TITLE,
        _ => ty::LABEL_SEMIBOLD,
    };
    let e = rich(&inline_cited(t, links.cites), font, m.fg, links).role("heading");
    let e = col().key(key.to_owned()).w_full().child(e);
    // Section headings get room above and a hairline, like GitHub's.
    if level <= 2 {
        e.pt(10.0).pb(6.0).border_sides([0.0, 0.0, 1.0, 0.0], m.border)
    } else {
        e.pt(4.0)
    }
}

fn list_el(key: &str, items: &[Item], links: Links) -> El {
    let m = colors();
    let mut c = col().key(key.to_owned()).w_full().gap(6.0).role("list");
    for (i, it) in items.iter().enumerate() {
        let numbered = it.marker != "•";
        let marker = text(it.marker.clone())
            .font(if numbered { ty::COUNT.lh(22.0) } else { ty::BODY })
            .color(m.fg_muted)
            .a11y_hidden();
        c = c.child(
            row()
                .key(format!("{key}/i{i}"))
                .role("listitem")
                .w_full()
                .pl(it.depth as f32 * 22.0)
                .gap(4.0)
                .items_start()
                .child(row().w(22.0).h(22.0).justify_end().pr(6.0).items_center().child(marker))
                .child(rich(&inline_cited(&it.text, links.cites), ty::BODY, m.fg, links).grow(1.0).shrink().min_w(0.0)),
        );
    }
    c
}

fn quote_el(key: &str, t: &str, links: Links) -> El {
    let m = colors();
    col()
        .key(key.to_owned())
        .w_full()
        .pl(14.0)
        .py(2.0)
        .border_sides([0.0, 0.0, 0.0, 3.0], m.border_strong)
        .child(rich(&inline_cited(t, links.cites), ty::BODY, m.fg_muted, links))
}

/// The language the highlighter knows a fence's tag as ("ts" is TypeScript).
pub fn lang(tag: &str) -> Option<String> {
    let tag = tag.trim().to_lowercase();
    if tag.is_empty() || tag == "text" || tag == "txt" || tag == "plain" {
        return None;
    }
    if rune_kit::syntax::known(&tag) {
        return Some(tag);
    }
    syntax::lang_for(&format!("file.{tag}")).map(str::to_owned)
}

fn code_el(key: &str, tag: &str, lines: &[String], k: &Kit) -> El {
    let m = colors();
    let numbered: Vec<(u32, &str)> = lines.iter().enumerate().map(|(i, l)| (i as u32 + 1, l.as_str())).collect();
    let colors = lang(tag).map(|l| syntax::highlight(&l, &numbered)).unwrap_or_default();
    let mut body = col().key("lines").min_w(0.0).py(8.0);
    for (n, l) in &numbered {
        let (shown, map) = syntax::display(l, false);
        let sp = syntax::spans(colors.get(n).map_or(&[][..], Vec::as_slice), &[], None, &map);
        let mut t = text(if shown.is_empty() { " ".to_owned() } else { shown }).font(ty::MONO).color(m.fg).nowrap().selectable(true);
        if !sp.is_empty() {
            t = t.spans(sp);
        }
        body = body.child(row().px(14.0).h(22.0).items_center().child(t));
    }
    let code = lines.join("\n");
    let label = if tag.trim().is_empty() { "code".to_owned() } else { tag.trim().to_owned() };
    let head = row()
        .key("head")
        .w_full()
        .h(32.0)
        .pl(14.0)
        .pr(4.0)
        .items_center()
        .fill(m.pane)
        .border_sides([0.0, 0.0, 1.0, 0.0], m.border)
        .child(text(label).font(ty::META_MONO).color(m.fg_muted).grow(1.0))
        .child(
            IconButton::new(&icons::COPY)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(rune_kit::ControlSize::Small)
                .label("Copy code")
                .on_press(move |s: &mut State, tx: &mut Tx| {
                    tx.copy(code.clone());
                    s.toast("Copied code", false, tx);
                })
                .build(k)
                .key("copy"),
        );
    col()
        .key(key.to_owned())
        .w_full()
        .min_w(0.0)
        .radius(size::RADIUS_LG)
        .border(1.0, m.border)
        .fill(m.surface)
        .clip_rounded(size::RADIUS_LG)
        .child(head)
        .child(col().key("scroll").w_full().min_w(0.0).scroll_x().child(body))
}

fn table_el(key: &str, head: &[String], rows: &[Vec<String>], links: Links) -> El {
    let m = colors();
    let n = head.len().max(rows.iter().map(Vec::len).max().unwrap_or(0)).max(1);
    // Columns share the width by how much they hold, within bounds and with their own margins: a name in code can't
    // wrap, and a sentence beside it can.
    let weight = |ci: usize| -> f32 {
        let longest = std::iter::once(head).chain(rows.iter().map(Vec::as_slice)).filter_map(|r| r.get(ci)).map(|c| inline_cited(c, links.cites).text.chars().count()).max().unwrap_or(0);
        (longest as f32).clamp(8.0, 24.0) + 5.0
    };
    let weights: Vec<f32> = (0..n).map(weight).collect();
    let total: f32 = weights.iter().sum();
    let line = |ri: usize, r: &[String], header: bool| -> El {
        let mut e = row().key(format!("r{ri}")).w_full().items_stretch().role("row");
        if header {
            e = e.fill(m.surface);
        }
        if ri < rows.len() {
            e = e.border_sides([0.0, 0.0, 1.0, 0.0], m.border);
        }
        for ci in 0..n {
            let cell = r.get(ci).map(String::as_str).unwrap_or("");
            let font = if header { ty::LABEL_SEMIBOLD } else { ty::LABEL };
            let mut c = col()
                .w_frac(weights[ci] / total)
                .min_w(0.0)
                .px(12.0)
                .py(8.0)
                .role(if header { "columnheader" } else { "cell" })
                .child(rich(&inline_cited(cell, links.cites), font, if header { m.fg } else { m.fg }, links));
            if ci > 0 {
                c = c.border_sides([0.0, 0.0, 0.0, 1.0], m.border);
            }
            e = e.child(c);
        }
        e
    };
    let mut t = col()
        .key(key.to_owned())
        .role("table")
        .w_full()
        .radius(size::RADIUS_MD)
        .border(1.0, m.border)
        .clip_rounded(size::RADIUS_MD)
        .child(line(0, head, true));
    for (ri, r) in rows.iter().enumerate() {
        t = t.child(line(ri + 1, r, false));
    }
    t
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_parse() {
        let src = "Intro **bold** line\nwraps here.\n\n## Setup\n\n1. One\n2. Two\n  - nested\n\n```ts\nconst a = 1;\n\nlet b = 2;\n```\n\n> Quote\n> more\n\n| A | B |\n|---|---|\n| [[Home|home]] | `x|y` |\n\n---\n";
        let b = parse(src);
        assert_eq!(b[0], Block::Para("Intro **bold** line wraps here.".into()));
        assert_eq!(b[1], Block::Heading { level: 2, text: "Setup".into() });
        let Block::List(items) = &b[2] else { panic!("a list: {:?}", b[2]) };
        assert_eq!(items.iter().map(|i| (i.depth, i.marker.as_str())).collect::<Vec<_>>(), [(0, "1."), (0, "2."), (1, "•")]);
        assert_eq!(b[3], Block::Code { lang: "ts".into(), lines: vec!["const a = 1;".into(), "".into(), "let b = 2;".into()] });
        assert_eq!(b[4], Block::Quote("Quote more".into()));
        assert_eq!(b[5], Block::Table { head: vec!["A".into(), "B".into()], rows: vec![vec!["[[Home|home]]".into(), "`x|y`".into()]] });
        assert_eq!(b[6], Block::Rule);
    }

    #[test]
    fn inline_marks_and_links() {
        let i = inline("See [[Release process]] and [[Ledger integration|the ledger]], **then** run `pnpm dev` *now*.");
        assert_eq!(i.text, "See Release process and the ledger, then run pnpm dev now.");
        let links: Vec<(&str, Target)> = i.links.iter().map(|(r, t)| (&i.text[r.clone()], t.clone())).collect();
        assert_eq!(links, [("Release process", Target::Page("Release process".into())), ("the ledger", Target::Page("Ledger integration".into()))]);
        let styled: Vec<(&str, Style)> = i.styles.iter().map(|(r, s)| (&i.text[r.clone()], *s)).collect();
        assert_eq!(styled, [("then", Style::Bold), ("pnpm dev", Style::Code), ("now", Style::Italic)]);
        // Stray marks stay as typed.
        assert_eq!(inline("2 * 3 and a ** b").text, "2 * 3 and a ** b");
        assert_eq!(Target::from_id(&Target::Page("A b".into()).id()), Some(Target::Page("A b".into())));
    }

    #[test]
    fn code_fence_languages() {
        assert!(lang("ts").is_some() && lang("typescript").is_some());
        assert_eq!(lang("sql").as_deref(), Some("sql"));
        assert!(lang("sh").is_some());
        assert_eq!(lang("text"), None);
        assert_eq!(lang(""), None);
    }

    #[test]
    fn links_inside_tables_and_lists_are_found() {
        let links = page_links("- [[A]]\n\n| x |\n|---|\n| [[B|bee]] |\n\n```\n[[NotALink]]\n```\n");
        assert_eq!(links, ["A", "B"]);
    }

    /// Knows `a`, `b` and `src-3`.
    fn known(id: &str) -> Option<String> {
        ["a", "b", "src-3"].contains(&id).then(|| format!("file {id}"))
    }

    #[test]
    fn markers_become_numbers_in_the_order_they_first_appear() {
        let src = "It retries.[^b] Then stops [^a][^b].\n\n- One[^src-3]\n\n| x |\n|---|\n| y[^a] |\n\n`[^a]` and\n\n```\n[^a]\n```\n";
        let cites = Cites::of(src, known);
        assert_eq!(cites.ids().collect::<Vec<_>>(), ["b", "a", "src-3"]);
        let i = inline_cited("It retries.[^b] Then stops [^a][^b].", &cites);
        assert_eq!(i.text, "It retries.¹ Then stops²\u{2009}¹.");
        assert_eq!(i.cites.iter().map(|(r, n)| (&i.text[r.clone()], *n)).collect::<Vec<_>>(), [("¹", 0), ("²", 1), ("¹", 0)]);
        assert_eq!(inline_cited("`[^a]`", &cites).text, "[^a]", "code stays code");
        assert_eq!(superscript(12), "¹²");
    }

    #[test]
    fn a_marker_nothing_knows_is_drawn_as_typed() {
        let cites = Cites::of("See[^gone] and [^a].", known);
        assert_eq!(inline_cited("See[^gone] and x[^a]", &cites).text, "See[^gone] and x¹");
        for odd in ["[^]", "[^a b]", "[^a", "[^", "[^é]", "[^a[^"] {
            assert_eq!(inline_cited(odd, &cites).text, odd);
            assert_eq!(inline(odd).text, odd);
        }
    }

    #[test]
    fn markers_stay_out_of_headings_and_link_names() {
        let heads = headings("## Refunds [^a]\n\n## Notes[^zz]\n", |id| id == "a");
        assert_eq!(heads, [(2, "Refunds".to_owned()), (2, "Notes[^zz]".to_owned())]);
        assert_eq!(page_links("See [[Refunds[^a]]] and [[Ledger[^b]|the ledger[^a]]]."), ["Refunds", "Ledger"]);
        assert_eq!(inline("[[Refunds[^a]]].").text, "Refunds.");
        assert_eq!(without("A line [^a], and more[^zz].", |id| id == "a"), "A line, and more[^zz].");
    }

    #[test]
    fn a_link_ends_within_its_length() {
        let link = |chars: usize| inline(&format!("[[{}]] and", "é".repeat(chars))).links.len();
        assert_eq!((link(200), link(201), link(2_000)), (1, 0, 0));
        assert_eq!(inline("[[a [b](c) and [d](e").links.len(), 1, "the start of nothing hides no link");
    }

    /// Rune takes seconds to lay out thousands of links in a row, so past a number no page of ours reaches they are
    /// plain text.
    #[test]
    fn a_page_of_nothing_but_links_and_numbers_draws_them_plain() {
        let one = Cites::of("[^1]", |_| Some(String::new()));
        let plain_from = |src: &str| inline_cited(src, &one).plain_from();
        let words = "**Refunds**[^1] and [[Ledger]][^1][^1], ".repeat(100);
        assert_eq!(plain_from(&words), inline_cited(&words, &one).text.len(), "any number of words with some each");
        assert_eq!(plain_from(&("a ".to_owned() + &"[[b]]".repeat(1_000))), 2 + MARKS_IN_A_WORD);
        let crowded = |n: usize| Cites::of(&"a[^1] ".repeat(n), |_| Some(String::new())).crowded;
        assert_eq!((crowded(NUMBERS), crowded(NUMBERS + 1)), (false, true));
    }

    /// One paragraph of 200,000 characters, the most a page holds. Each has to take a time that grows with its length
    /// only: a scan to the end for each sign takes minutes.
    #[test]
    fn a_long_page_of_any_sign_is_read_at_once() {
        let signs = [
            "[", "[[", "[^", "[^1]", "[[[^1]", "]", "](", "[a](", "[a](b) ", "`", "`a`[^1]", "*", "**", "* ", "*a", "*a*[^1]", "**a** ", "|",
        ];
        for sign in signs {
            for end in ["", "]]", "](", "](b)", "*", "`"] {
                let text = "x ".to_owned() + &sign.repeat(200_000 / sign.len()) + end;
                let start = std::time::Instant::now();
                let cites = Cites::of(&text, |id| (id == "1").then(String::new));
                inline_cited(&text, &cites);
                let took = start.elapsed();
                assert!(took.as_secs() < 5, "{sign:?}, then {end:?}: {took:?}");
            }
        }
    }
}
