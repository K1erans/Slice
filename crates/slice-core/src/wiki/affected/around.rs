//! The code around a comment.

use super::numbered::Numbered;

/// How many lines on each side count when a comment stands by itself.
const NEAREST: usize = 3;

/// How the lines of a comment start. A line of a block comment may start with `*`.
const SIGNS: [&str; 8] = ["//", "/*", "*", "#", "--", ";", "%", "<!--"];

/// The lines around the comment on lines `start` to `end`: what a reason taken from it depends on. Blank lines and the
/// spaces at a line's end are left out, so they never count as a change.
///
/// Only indentation, blank lines and the signs comments start with tell what a comment is about:
///
/// - Usually it is what starts on the line right after the comment: that line and the ones below it, up to a line with
///   less indentation, the next comment at the same indentation, or a blank line that isn't followed by a deeper line.
///   That holds a function, a type, a setting or a group of statements.
/// - Text without a sign, such as a Python docstring, is about the block it stands in: the closest line above with
///   less indentation, and all below that is as deep as the text.
/// - Otherwise, as for a comment at the top of a file with a blank line after it, it is the nearest three lines on
///   each side.
pub fn around(text: &Numbered, start: u32, end: u32) -> Vec<&str> {
    if text.range(start, end).is_none() {
        return Vec::new();
    }
    let numbers = match kind(text.line(start)) {
        Some(sign) => below(text, end, sign),
        None => match header(text, start) {
            // It is inside a block comment without signs of its own.
            Some(open) if kind(text.line(open)) == Some("/*") => below(text, end, "/*"),
            Some(open) => Some(block(text, open, start)),
            None => None,
        },
    };
    let numbers = numbers.unwrap_or_else(|| nearest(text, start, end));
    let numbers = numbers.into_iter().filter(|n| !(start..=end).contains(n));
    let lines = numbers.map(|n| text.line(n).trim_end());
    lines.filter(|line| !line.is_empty()).collect()
}

/// The sign `line` starts with, when it is a comment. All lines of a block comment have the same one.
fn kind(line: &str) -> Option<&'static str> {
    let line = line.trim_start();
    let sign = SIGNS.into_iter().find(|sign| line.starts_with(sign))?;
    Some(if sign == "*" { "/*" } else { sign })
}

fn indent(line: &str) -> usize {
    line.len() - line.trim_start().len()
}

fn blank(line: &str) -> bool {
    line.trim().is_empty()
}

/// What starts right after the comment that line `end` is part of. `None`: nothing does.
fn below(text: &Numbered, end: u32, sign: &str) -> Option<Vec<u32>> {
    let mut last = end;
    if sign == "/*" {
        let closes = |n: &u32| text.line(*n).contains("*/");
        last = (end..=text.count()).find(closes)?;
    } else {
        while kind(text.line(last + 1)) == Some(sign) {
            last += 1;
        }
    }
    let first = last + 1;
    if blank(text.line(first)) || indent(text.line(first)) < indent(text.line(end)) {
        return None;
    }
    let depth = indent(text.line(first));
    let mut out = vec![first];
    let mut after_blank = false;
    for n in first + 1..=text.count() {
        let line = text.line(n);
        if blank(line) {
            after_blank = true;
            continue;
        }
        let same = indent(line) == depth;
        if indent(line) < depth || same && (after_blank || kind(line) == Some(sign)) {
            break;
        }
        after_blank = false;
        out.push(n);
    }
    Some(out)
}

/// The closest line above `start` with less indentation.
fn header(text: &Numbered, start: u32) -> Option<u32> {
    let depth = indent(text.line(start));
    let above = |n: &u32| !blank(text.line(*n)) && indent(text.line(*n)) < depth;
    (1..start).rev().find(above)
}

/// The line `open`, and the lines below it that are at least as deep as line `inside`.
fn block(text: &Numbered, open: u32, inside: u32) -> Vec<u32> {
    let depth = indent(text.line(inside));
    let deep = |n: &u32| blank(text.line(*n)) || indent(text.line(*n)) >= depth;
    let body = (open + 1..=text.count()).take_while(deep);
    std::iter::once(open).chain(body).collect()
}

fn nearest(text: &Numbered, start: u32, end: u32) -> Vec<u32> {
    let full = |n: &u32| !blank(text.line(*n));
    let above = (1..start).rev().filter(full).take(NEAREST);
    let below = (end + 1..=text.count()).filter(full).take(NEAREST);
    let mut out: Vec<u32> = above.chain(below).collect();
    out.sort_unstable();
    out
}
