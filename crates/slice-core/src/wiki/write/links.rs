//! Links that lead nowhere, or somewhere other than a web page, become plain text.

use super::before::Before;
use crate::wiki::link_name;
use crate::wiki::text::{code_spans, within};
use std::ops::Range;

/// `body` with only the links that work, but for what stood there before: `[[Page]]` to one of `titles`, and
/// `[text](url)` to the web.
pub fn keep_working(body: &str, titles: &[&str], before: &Before) -> String {
    let names: Vec<String> = titles.iter().map(|t| link_name(t)).collect();
    before.correct(body, |text| web_links(&page_links(text, &names)))
}

fn page_links(text: &str, names: &[String]) -> String {
    let code = code_spans(text);
    let mut out = String::with_capacity(text.len());
    let mut from = 0;
    while let Some(open) = find(text, "[[", from, &code) {
        let Some(len) = text[open..].find("]]") else {
            break;
        };
        let inner = &text[open + 2..open + len];
        let end = open + len + 2;
        let (page, label) = inner.split_once('|').unwrap_or((inner, inner));
        out.push_str(&text[from..open]);
        match names.contains(&link_name(page)) {
            true => out.push_str(&text[open..end]),
            false => out.push_str(label.trim()),
        }
        from = end;
    }
    out + &text[from..]
}

/// Works from each `](`, so a bracket in the label can't hide a target from this and not from the page view.
fn web_links(text: &str) -> String {
    let code = code_spans(text);
    let mut cut: Vec<Range<usize>> = Vec::new();
    let mut from = 0;
    while let Some(middle) = find(text, "](", from, &code) {
        from = middle + 2;
        let Some(len) = text[from..].find(')') else {
            break;
        };
        let target = text[from..from + len].trim().to_lowercase();
        let web = target.starts_with("https://") || target.starts_with("http://");
        let label = label_start(text, middle, &code);
        // A picture isn't drawn: it's a link too.
        if let Some(open) = label.filter(|open| text[..*open].ends_with('!')) {
            cut.push(open - 1..open);
        }
        from += len + 1;
        if !web {
            cut.extend(label.map(|open| open..open + 1));
            cut.push(middle..from);
        }
    }
    cut.sort_by_key(|range| range.start);
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for range in cut {
        out.push_str(&text[at.min(range.start)..range.start]);
        at = at.max(range.end);
    }
    out + &text[at..]
}

/// The `[` that the `]` at `close` belongs to.
fn label_start(text: &str, close: usize, code: &[Range<usize>]) -> Option<usize> {
    let mut depth = 0;
    text[..close]
        .char_indices()
        .rev()
        .take(1000)
        .filter(|(at, _)| !within(code, *at))
        .find_map(|(at, c)| {
            match c {
                ']' => depth += 1,
                '[' if depth == 0 => return Some(at),
                '[' => depth -= 1,
                _ => {}
            }
            None
        })
}

/// The first `what` from byte `from` that isn't in a code span.
fn find(text: &str, what: &str, from: usize, code: &[Range<usize>]) -> Option<usize> {
    text[from..]
        .match_indices(what)
        .map(|(at, _)| from + at)
        .find(|at| !within(code, *at))
}
