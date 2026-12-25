//! A page's Markdown as sentences: what the reason check numbers, cites and removes. Pure.
//!
//! The dialect is the one the page view draws (`views::autowiki::markup`), so nothing it shows as text is taken for
//! code here: any line that starts with three backticks opens or closes a code block.
//!
//! A **statement** is a paragraph, a list item or a table row. It holds sentences; a table row is one sentence.

mod edit;

pub use edit::{Becomes, Change, Edited, edit, edit_beside, is_lead_in};

use std::collections::BTreeSet;
use std::ops::Range;

/// How many paragraphs, list items and table rows of `body` have no source marker. Headings and code don't count.
pub fn unsourced(body: &str) -> usize {
    parts(body)
        .iter()
        .filter(|part| {
            !part.sentences.is_empty() && markers_in(&body[part.span.clone()]).is_empty()
        })
        .count()
}

/// What a run of lines is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Blank,
    /// A whole code block with its fences.
    Code,
    Heading(usize),
    Rule,
    /// A table's heading row and the rule under it.
    TableHead,
    Row,
    /// A list item, by the width of its indent.
    Item(usize),
    Paragraph,
}

/// Whole lines of a body. Its parts in order are the body, byte for byte.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Part {
    pub kind: Kind,
    pub span: Range<usize>,
    /// Byte ranges in the body, in order. Only statements have them.
    pub sentences: Vec<Range<usize>>,
    /// The bytes of a bold label (`**Tests.**`) at the start of the first sentence.
    pub label: usize,
}

/// `body` as its parts.
pub fn parts(body: &str) -> Vec<Part> {
    let mut lines = Vec::new();
    let mut at = 0;
    for line in body.split_inclusive('\n') {
        lines.push(at..at + line.len());
        at += line.len();
    }
    let text = |i: usize| lines.get(i).map_or("", |l| body[l.clone()].trim());
    let table_starts = |i: usize| text(i).starts_with('|') && is_table_rule(text(i + 1));
    let mut out: Vec<Part> = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let first = i;
        let line = text(i);
        i += 1;
        let kind = if line.is_empty() {
            Kind::Blank
        } else if line.starts_with("```") {
            while i < lines.len() && !text(i).starts_with("```") {
                i += 1;
            }
            i = (i + 1).min(lines.len());
            Kind::Code
        } else if let Some(level) = heading(line) {
            Kind::Heading(level)
        } else if is_rule(line) {
            Kind::Rule
        } else if line.starts_with('|')
            && matches!(out.last(), Some(p) if matches!(p.kind, Kind::TableHead | Kind::Row))
        {
            Kind::Row
        } else if table_starts(first) {
            i += 1;
            Kind::TableHead
        } else {
            let item = item(&body[lines[first].clone()]);
            let quote = line.starts_with('>');
            while i < lines.len() {
                let next = text(i);
                if next.is_empty()
                    || next.starts_with("```")
                    || heading(next).is_some()
                    || is_rule(next)
                    || next.starts_with('>') != quote
                    || self::item(&body[lines[i].clone()]).is_some()
                    || table_starts(i)
                {
                    break;
                }
                i += 1;
            }
            item.map_or(Kind::Paragraph, |(indent, _)| Kind::Item(indent))
        };
        let span = lines[first].start..lines[i - 1].end;
        let source = &body[span.clone()];
        let start = text_start(kind, source);
        let text = source[start..].trim_end();
        let (sentences, label) = match kind {
            Kind::Row => (std::iter::once(0..text.len()).collect(), 0),
            Kind::Item(_) | Kind::Paragraph => sentences_of(text),
            _ => (Vec::new(), 0),
        };
        let start = span.start + start;
        out.push(Part {
            kind,
            sentences: sentences
                .into_iter()
                .map(|s| start + s.start..start + s.end)
                .collect(),
            span,
            label,
        });
    }
    out
}

/// Every sentence of `body`, in order: the reason check's numbers count these from 1.
pub fn sentences(body: &str) -> Vec<Range<usize>> {
    parts(body).into_iter().flat_map(|p| p.sentences).collect()
}

/// What a stretch of a body is, for comparing two bodies.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum UnitKind {
    Sentence,
    /// A heading, or a table's heading row with its rule.
    Heading,
    /// A line in a code block.
    CodeLine,
    /// What stands between those: list signs, line breaks, code fences, rules.
    Layout,
}

/// `body` cut into units: in order they are the body, byte for byte. None is empty.
pub fn units(body: &str) -> Vec<(UnitKind, Range<usize>)> {
    let mut out: Vec<(UnitKind, Range<usize>)> = Vec::new();
    let mut from = 0;
    let mut add = |kind, unit: Range<usize>| {
        if from < unit.start {
            out.push((UnitKind::Layout, from..unit.start));
        }
        from = unit.end;
        if !unit.is_empty() {
            out.push((kind, unit));
        }
    };
    let trimmed = |span: Range<usize>| span.start..span.start + body[span].trim_end().len();
    for part in parts(body) {
        match part.kind {
            Kind::Code => {
                let mut at = part.span.start;
                for line in body[part.span].split_inclusive('\n') {
                    if !line.trim_start().starts_with("```") {
                        add(UnitKind::CodeLine, trimmed(at..at + line.len()));
                    }
                    at += line.len();
                }
            }
            Kind::Heading(_) | Kind::TableHead => add(UnitKind::Heading, trimmed(part.span)),
            _ => {
                for sentence in part.sentences {
                    add(UnitKind::Sentence, sentence);
                }
            }
        }
    }
    add(UnitKind::Layout, body.len()..body.len());
    out
}

/// The ids sentence `n` (from 0) rests on: its own markers, or without one those of its paragraph, list or table,
/// or of the line that introduces the list or table.
pub fn leans_on(body: &str, n: usize) -> Vec<String> {
    let parts = parts(body);
    let mut before = 0;
    let Some(at) = parts.iter().position(|p| {
        before += p.sentences.len();
        n < before
    }) else {
        return Vec::new();
    };
    let ids = |range: Range<usize>| {
        markers_in(&body[range])
            .into_iter()
            .map(|(_, id)| id.to_owned())
            .collect::<Vec<_>>()
    };
    let part = &parts[at];
    let own = ids(part.sentences[n + part.sentences.len() - before].clone());
    if !own.is_empty() {
        return own;
    }
    let same = |p: &Part| match part.kind {
        Kind::Item(_) => matches!(p.kind, Kind::Item(_)),
        Kind::Row => matches!(p.kind, Kind::Row | Kind::TableHead),
        _ => false,
    };
    let first = (0..at)
        .rev()
        .take_while(|i| same(&parts[*i]))
        .last()
        .unwrap_or(at);
    let last = (at + 1..parts.len())
        .take_while(|i| same(&parts[*i]))
        .last()
        .unwrap_or(at);
    let group = ids(parts[first].span.start..parts[last].span.end);
    if !group.is_empty() || part.kind == Kind::Paragraph {
        return group;
    }
    parts[..first]
        .iter()
        .rfind(|p| p.kind != Kind::Blank)
        .filter(|p| p.kind == Kind::Paragraph)
        .map_or_else(Vec::new, |p| ids(p.span.clone()))
}

/// `body` with `change` applied to everything but its code blocks.
pub fn map_prose(body: &str, mut change: impl FnMut(&str) -> String) -> String {
    parts(body)
        .into_iter()
        .map(|part| match part.kind {
            Kind::Code => body[part.span].to_owned(),
            _ => change(&body[part.span]),
        })
        .collect()
}

/// The ids in the markers of `body`, code blocks left out.
pub fn cited(body: &str) -> BTreeSet<String> {
    let prose = parts(body).into_iter().filter(|p| p.kind != Kind::Code);
    let ids = prose.flat_map(|p| markers_in(&body[p.span]));
    ids.map(|(_, id)| id.to_owned()).collect()
}

/// `text` (no code blocks) with every marker's id replaced by what `id` gives; a marker it gives nothing for goes,
/// with the space before it.
pub fn map_markers(text: &str, mut id: impl FnMut(&str) -> Option<String>) -> String {
    let mut out = String::with_capacity(text.len());
    let mut from = 0;
    for (span, old) in markers_in(text) {
        out.push_str(&text[from..span.start]);
        match id(old) {
            Some(new) => out.push_str(&format!("[^{new}]")),
            None => out.truncate(out.trim_end_matches([' ', '\t']).len()),
        }
        from = span.end;
    }
    out + &text[from..]
}

/// `text` without its markers.
pub fn plain(text: &str) -> String {
    map_markers(text, |_| None).trim().to_owned()
}

/// The `[^id]` markers of `text` (no code blocks) and their ids. One in a code span is code.
pub fn markers_in(text: &str) -> Vec<(Range<usize>, &str)> {
    let code = code_spans(text);
    text.match_indices("[^")
        .filter(|(at, _)| !within(&code, *at))
        .filter_map(|(at, _)| marker(&text[at..]).map(|id| (at..at + 3 + id.len(), id)))
        .collect()
}

/// The id of the marker `text` starts with.
pub fn marker(text: &str) -> Option<&str> {
    let rest = text.strip_prefix("[^")?;
    let len = rest
        .bytes()
        .take(41)
        .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        .count();
    ((1..=40).contains(&len) && rest[len..].starts_with(']')).then(|| &rest[..len])
}

/// The code spans of `text`, backticks included.
pub fn code_spans(text: &str) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut at = 0;
    while let Some(open) = text[at..].find('`').map(|i| at + i) {
        let Some(close) = text[open + 1..].find('`').map(|i| open + 1 + i) else {
            break;
        };
        out.push(open..close + 1);
        at = close + 1;
    }
    out
}

/// Whether byte `at` is in one of `spans`, which are in order.
pub fn within(spans: &[Range<usize>], at: usize) -> bool {
    let next = spans.partition_point(|s| s.end <= at);
    spans.get(next).is_some_and(|s| s.start <= at)
}

/// How many cells a table row has.
pub fn cells(row: &str) -> usize {
    let code = code_spans(row);
    let inner = row.trim().trim_start_matches('|');
    let offset = row.len() - row.trim_start().len() + row.trim().len() - inner.len();
    let bars = inner
        .char_indices()
        .filter(|(i, c)| *c == '|' && !within(&code, offset + i) && !inner[..*i].ends_with('\\'));
    bars.count() + usize::from(!ends_with_bar(row))
}

fn ends_with_bar(row: &str) -> bool {
    row.trim_end()
        .strip_suffix('|')
        .is_some_and(|rest| !rest.ends_with('\\'))
}

fn heading(line: &str) -> Option<usize> {
    let level = line.bytes().take_while(|b| *b == b'#').count();
    ((1..=6).contains(&level) && line[level..].starts_with(' ')).then_some(level)
}

fn is_rule(line: &str) -> bool {
    line.len() >= 3 && (line.bytes().all(|b| b == b'-') || line.bytes().all(|b| b == b'*'))
}

fn is_table_rule(line: &str) -> bool {
    line.starts_with('|')
        && line.contains('-')
        && line.bytes().all(|b| matches!(b, b'|' | b'-' | b':' | b' '))
}

/// A list item's indent, and where its text starts.
fn item(line: &str) -> Option<(usize, usize)> {
    let rest = line.trim_start();
    let indent = line.len() - rest.len();
    let sign = match rest.as_bytes().first()? {
        b'-' | b'*' | b'+' => 1,
        _ => {
            let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
            if !(1..=3).contains(&digits) || !rest[digits..].starts_with('.') {
                return None;
            }
            digits + 1
        }
    };
    let text = &rest[sign..];
    text.starts_with(' ')
        .then(|| (indent, indent + sign + text.len() - text.trim_start().len()))
}

/// Whether `line` would read as something other than a paragraph: such words can't stand in for a sentence.
pub fn starts_block(line: &str) -> bool {
    item(line).is_some() || line.starts_with(['#', '>', '|']) || line.starts_with("```")
}

/// Where a statement's text starts: after the indent, and a list item's or a quote's sign.
fn text_start(kind: Kind, source: &str) -> usize {
    let text = match kind {
        Kind::Item(_) => return item(source).map_or(0, |(_, start)| start),
        Kind::Paragraph => source.trim_start_matches(|c: char| c == '>' || c.is_whitespace()),
        _ => source.trim_start(),
    };
    source.len() - text.len()
}

/// The sentences of a paragraph's or list item's `text`, and the length of its label.
fn sentences_of(text: &str) -> (Vec<Range<usize>>, usize) {
    let label = label(text);
    let code = code_spans(text);
    // Looked for once: a page of full stops would have every one of them read to its end.
    let last_word = words(text).last();
    let mut out: Vec<Range<usize>> = Vec::new();
    let mut start = 0;
    let mut push = |range: Range<usize>| match out.last_mut() {
        // Bare signs and markers belong to the sentence before them.
        Some(last) if !has_words(&text[range.clone()]) => last.end = range.end,
        _ => out.push(range),
    };
    let mut at = label;
    while let Some(c) = text[at..].chars().next() {
        if text[at..].starts_with("[[") {
            // A page's name may hold a full stop.
            let name = text[at..].char_indices().take(200);
            at += name
                .filter(|(_, c)| matches!(c, ']' | '\n'))
                .map(|(end, _)| end)
                .next()
                .unwrap_or(2);
            continue;
        }
        if within(&code, at) {
            at = code[code.partition_point(|s| s.end <= at)].end;
            continue;
        }
        if !matches!(c, '.' | '!' | '?') {
            at += c.len_utf8();
            continue;
        }
        let end = sentence_end(text, at);
        let next = text[end..].trim_start_matches(|c: char| c.is_whitespace() || c == '>');
        let next_at = text.len() - next.len();
        if next_at > end && last_word >= Some(next_at) && opens(next, &text[start..at], c) {
            push(start..end);
            start = next_at;
        }
        at = next_at.max(end);
    }
    if start < text.len() {
        push(start..text.len());
    }
    if out.len() == 1 && !has_words(text) {
        out.clear();
    }
    (out, label)
}

/// Whether `text` says anything besides signs and markers.
fn has_words(text: &str) -> bool {
    words(text).next().is_some()
}

/// Where `text` has a letter or digit that isn't in a marker.
fn words(text: &str) -> impl Iterator<Item = usize> {
    let mut at = 0;
    std::iter::from_fn(move || {
        while let Some(next) = text[at..].find(|c: char| c.is_alphanumeric() || c == '[') {
            at += next;
            let found = at;
            let rest = &text[at..];
            match marker(rest) {
                Some(id) => at += id.len() + 3,
                None if rest.starts_with('[') => at += 1,
                None => {
                    at += rest.chars().next().map_or(1, char::len_utf8);
                    return Some(found);
                }
            }
        }
        None
    })
}

/// Where the sentence whose full stop is at `at` ends: after closing quotes and brackets, and the markers that follow.
fn sentence_end(text: &str, at: usize) -> usize {
    let closed = text[at..].trim_start_matches(['.', '!', '?', '"', '\'', '”', '’', ')', '*', '_']);
    let mut end = text.len() - closed.len();
    loop {
        let rest = text[end..].trim_start();
        match marker(rest) {
            Some(id) => end = text.len() - rest.len() + id.len() + 3,
            None => return end,
        }
    }
}

/// Whether `next` starts a sentence after `before`, which `stop` ended.
fn opens(next: &str, before: &str, stop: char) -> bool {
    const NEVER_LAST: [&str; 9] = ["e.g", "i.e", "vs", "cf", "mr", "mrs", "dr", "approx", "fig"];
    const RARELY_LAST: [&str; 14] = [
        "etc", "resp", "esp", "ex", "no", "ca", "al", "inc", "ltd", "max", "min", "sec", "incl",
        "excl",
    ];
    let first = next.chars().next().unwrap_or(' ');
    // The last word, without what closes around it: "(like this)" and "`this`".
    let before = before.trim_end_matches([')', '`', '"', '”', '*', '_']);
    let start = before.rfind(|c: char| !(c.is_alphanumeric() || c == '.'));
    let word = before[start.unwrap_or(0)..]
        .trim_start_matches(|c: char| !c.is_alphanumeric())
        .to_lowercase();
    if stop == '.' && NEVER_LAST.contains(&word.as_str()) {
        return false;
    }
    if first.is_lowercase() {
        // "…an OIDC token. npm uses it": a name, unless the dot only shortened a word.
        return word.chars().count() >= 3
            && !word.contains('.')
            && !RARELY_LAST.contains(&word.as_str());
    }
    first.is_alphabetic() || "`\"“‘'*([_".contains(first)
}

/// The length of a bold label such as `**Tests.**` or `**Tests**:` that `text` starts with, when more follows.
fn label(text: &str) -> usize {
    let Some(inner) = text.strip_prefix("**") else {
        return 0;
    };
    let Some(close) = inner.find("**").filter(|n| *n <= 60) else {
        return 0;
    };
    let after = &inner[close + 2..];
    let len = if inner[..close].ends_with(['.', ':', '!', '?']) {
        close + 4
    } else if after.starts_with([':', '.']) {
        close + 5
    } else {
        return 0;
    };
    let more = text[len..].starts_with(char::is_whitespace) && has_words(&text[len..]);
    if more { len } else { 0 }
}

#[cfg(test)]
mod tests;
