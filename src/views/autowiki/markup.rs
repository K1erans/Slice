//! The AutoWiki's Markdown: a small dialect parsed into blocks and drawn with Slice's
//! type scale.
//!
//! Blocks: `#`–`###` headings, paragraphs, `-`/`*` bullets and `1.` numbered lists
//! (nested by indenting two spaces), fenced code with a language (highlighted by the
//! shared diff highlighter, `views::diff::syntax`), `>` quotes, pipe tables and `---`.
//! Inline: `**bold**`, `*italic*`, `` `code` ``, `[text](url)` and `[[Page name]]` /
//! `[[Page name|text]]` links between pages. A link to a page that doesn't exist is drawn
//! in amber; pressing it offers to create the page (see `autowiki::open_link`).

use std::ops::Range;

use rune::{El, Link, LinkPaint, Span, Tx, col, row, text};
use rune_kit::{IconButton, IconButtonVariant, Kit};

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
                    // A wrapped line continues the item above.
                    None => {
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
                if l.is_empty() || l.starts_with("```") || heading(l).is_some() || l.starts_with('>') || list_marker(lines[i]).is_some() || is_rule(l) {
                    break;
                }
                if l.starts_with('|') && lines.get(i + 1).is_some_and(|n| is_table_rule(n.trim())) {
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

/// Every heading of `src`: `(level, text)` in order, as [`Block::Heading`] has them.
pub fn headings(src: &str) -> Vec<(u8, String)> {
    parse(src)
        .into_iter()
        .filter_map(|b| match b {
            Block::Heading { level, text } => Some((level, inline(&text).text)),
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
}

/// Parse inline marks. Unclosed marks are kept as typed.
pub fn inline(src: &str) -> Inline {
    let mut out = Inline::default();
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
        } else if let Some(body) = rest.strip_prefix("[[")
            && let Some(end) = body.find("]]")
        {
            let inner = &body[..end];
            let (page, label) = match inner.split_once('|') {
                Some((p, l)) => (p.trim(), l.trim()),
                None => (inner.trim(), inner.trim()),
            };
            let at = out.text.len();
            out.text.push_str(label);
            out.links.push((at..out.text.len(), Target::Page(page.to_owned())));
            i += end + 4;
        } else if let Some(body) = rest.strip_prefix('[')
            && let Some(close) = body.find("](")
            && let Some(end) = body[close + 2..].find(')')
        {
            let at = out.text.len();
            out.text.push_str(&body[..close]);
            let url = body[close + 2..close + 2 + end].to_owned();
            out.links.push((at..out.text.len(), Target::Url(url)));
            i += 1 + close + 2 + end + 1;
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

/// A `*` opens italics when a word follows it and a closing `*` comes later.
fn opens_italic(src: &str, i: usize) -> bool {
    let after = &src[i + 1..];
    after.chars().next().is_some_and(|c| !c.is_whitespace() && c != '*') && after.contains('*')
}

/// Every `[[Page]]` named in `src`, in order (duplicates kept).
pub fn page_links(src: &str) -> Vec<String> {
    let mut out = Vec::new();
    for b in parse(src) {
        let texts: Vec<String> = match b {
            Block::Heading { text, .. } | Block::Para(text) | Block::Quote(text) => vec![text],
            Block::List(items) => items.into_iter().map(|i| i.text).collect(),
            Block::Table { head, rows } => head.into_iter().chain(rows.into_iter().flatten()).collect(),
            Block::Code { .. } | Block::Rule => Vec::new(),
        };
        for t in texts {
            out.extend(inline(&t).links.into_iter().filter_map(|(_, target)| match target {
                Target::Page(p) => Some(p),
                Target::Url(_) => None,
            }));
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Drawing

/// What a page link resolves to, for its look.
pub type Exists<'a> = &'a dyn Fn(&str) -> bool;

/// `src` drawn as a column of blocks. `key` prefixes every child key (headings are
/// `{key}/h/{n}`, which the contents rail scrolls to). `on_link` gets a [`Target::id`].
pub fn render(key: &str, src: &str, exists: Exists, on_link: fn(&mut State, &str, &mut Tx), k: &Kit) -> El {
    let mut c = col().key(key.to_owned()).w_full().min_w(0.0).gap(14.0);
    let mut heading_n = 0;
    for (bi, b) in parse(src).iter().enumerate() {
        let bk = format!("{key}/b{bi}");
        let e = match b {
            Block::Heading { level, text: t } => {
                let e = heading_el(&format!("{key}/h/{heading_n}"), *level, t, exists, on_link);
                heading_n += 1;
                e
            }
            Block::Para(t) => rich(&inline(t), ty::BODY, colors().fg, exists, on_link).key(bk),
            Block::List(items) => list_el(&bk, items, exists, on_link),
            Block::Code { lang, lines } => code_el(&bk, lang, lines, k),
            Block::Quote(t) => quote_el(&bk, t, exists, on_link),
            Block::Table { head, rows } => table_el(&bk, head, rows, exists, on_link),
            Block::Rule => rune_kit::Divider::horizontal().build(k).key(bk),
        };
        c = c.child(e);
    }
    c
}

/// Inline Markdown as one wrapping, selectable text with its marks and links.
pub fn rich(inl: &Inline, font: rune::tok::TextStyle, color: rune::Color, exists: Exists, on_link: fn(&mut State, &str, &mut Tx)) -> El {
    let m = colors();
    let mut spans: Vec<Span> = inl
        .styles
        .iter()
        .map(|(r, st)| match st {
            Style::Bold => Span::new(r.start, r.end).weight(600.0).color(m.fg),
            Style::Italic => Span::new(r.start, r.end).italic(),
            Style::Code => Span::new(r.start, r.end).mono().size((font.size - 1.5).max(11.0)).bg(m.muted, 3.0).color(m.fg),
        })
        .collect();
    let mut e = text(inl.text.clone()).font(font).color(color).wrap().selectable(true);
    for (r, target) in &inl.links {
        let label = &inl.text[r.clone()];
        let link = Link::new(r.clone(), target.id());
        let (span, link) = match target {
            Target::Page(p) if exists(p) => (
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
    if !spans.is_empty() {
        e = e.spans(spans);
    }
    if !inl.links.is_empty() {
        e = e.on_link(move |s: &mut State, id: &str, tx: &mut Tx| on_link(s, id, tx));
    }
    e
}

fn heading_el(key: &str, level: u8, t: &str, exists: Exists, on_link: fn(&mut State, &str, &mut Tx)) -> El {
    let m = colors();
    let font = match level {
        1 => ty::TITLE,
        2 => ty::H2,
        3 => ty::ROW_TITLE,
        _ => ty::LABEL_SEMIBOLD,
    };
    let e = rich(&inline(t), font, m.fg, exists, on_link).role("heading");
    let e = col().key(key.to_owned()).w_full().child(e);
    // Section headings get room above and a hairline, like GitHub's.
    if level <= 2 {
        e.pt(10.0).pb(6.0).border_sides([0.0, 0.0, 1.0, 0.0], m.border)
    } else {
        e.pt(4.0)
    }
}

fn list_el(key: &str, items: &[Item], exists: Exists, on_link: fn(&mut State, &str, &mut Tx)) -> El {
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
                .child(rich(&inline(&it.text), ty::BODY, m.fg, exists, on_link).grow(1.0).shrink().min_w(0.0)),
        );
    }
    c
}

fn quote_el(key: &str, t: &str, exists: Exists, on_link: fn(&mut State, &str, &mut Tx)) -> El {
    let m = colors();
    col()
        .key(key.to_owned())
        .w_full()
        .pl(14.0)
        .py(2.0)
        .border_sides([0.0, 0.0, 0.0, 3.0], m.border_strong)
        .child(rich(&inline(t), ty::BODY, m.fg_muted, exists, on_link))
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

fn table_el(key: &str, head: &[String], rows: &[Vec<String>], exists: Exists, on_link: fn(&mut State, &str, &mut Tx)) -> El {
    let m = colors();
    let n = head.len().max(rows.iter().map(Vec::len).max().unwrap_or(0)).max(1);
    // Columns share the width by how much they hold, within bounds.
    let weight = |ci: usize| -> f32 {
        let longest = std::iter::once(head).chain(rows.iter().map(Vec::as_slice)).filter_map(|r| r.get(ci)).map(|c| inline(c).text.chars().count()).max().unwrap_or(0);
        (longest as f32).clamp(8.0, 36.0)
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
                .child(rich(&inline(cell), font, if header { m.fg } else { m.fg }, exists, on_link));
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
}
