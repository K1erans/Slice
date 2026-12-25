//! What a change does to a page, drawn to be read: the app's diff colours over whole paragraphs that wrap, the words
//! that changed marked one by one, and the section each part of it is in.
//!
//! The shared diff view marks everything between a line's first and last change, and lets long lines run out of sight.
//! A line of code bears that; a paragraph, which is one line here, doesn't.

use std::ops::Range;

use rune::{El, col, row, text};
use rune_kit::diff::{Hunk, Line, LineKind};

use super::history::{Op, script};
use super::markup;
use crate::state::FileDiff;
use crate::theme::{colors, ty};
use crate::views::diff::{self, model, syntax};

/// The change `f` makes, each paragraph in full.
pub fn view(key: &str, f: &FileDiff) -> El {
    let m = colors();
    let parsed = model::parsed(f);
    let painted = syntax::of(&parsed);
    let mut c = col()
        .key(key.to_owned())
        .w_full()
        .min_w(0.0)
        .py(6.0)
        .fill(m.bg);
    let mut section = None;
    for (h, hunk) in parsed.hunks.iter().enumerate() {
        let lines = shown(hunk);
        let within = parsed.head.as_deref().and_then(|page| {
            let first = lines.iter().find_map(|(_, line)| line.new)? as usize;
            // A part that begins with its heading says so itself.
            let above = markup::section(page, first.saturating_sub(1));
            above.filter(|above| markup::section(page, first).as_ref() == Some(above))
        });
        if h > 0 || within.is_some() {
            let named = within.clone().filter(|_| within != section);
            c = c.child(between(named, h > 0));
        }
        section = within;
        for (i, line) in lines {
            c = c.child(line_row(format!("{key}/{h}/{i}"), hunk, line, painted));
        }
    }
    c
}

/// The lines of `hunk` with their places in it, without the empty ones around the change.
fn shown(hunk: &Hunk) -> Vec<(usize, &Line)> {
    let says = |line: &Line| line.kind != LineKind::Context || !line.text.trim().is_empty();
    let first = hunk.lines.iter().position(says).unwrap_or(0);
    let end = hunk.lines.iter().rposition(says).map_or(0, |i| i + 1);
    let lines = hunk.lines.iter().enumerate();
    lines.take(end).skip(first).collect()
}

/// Over a part of the change: the section it is in, or that lines were left out.
fn between(section: Option<String>, gap: bool) -> El {
    let m = colors();
    let line = row().w_full().min_h(24.0).items_center().pr(16.0);
    match section {
        Some(section) => line.pl(32.0).child(
            text(section)
                .font(ty::META)
                .color(m.fg_muted)
                .truncate()
                .shrink()
                .min_w(0.0),
        ),
        None => line
            .pl(12.0)
            .children(gap.then(|| text("⋯").font(ty::MONO).color(m.fg_faint).a11y_hidden())),
    }
}

fn line_row(key: String, hunk: &Hunk, line: &Line, painted: Option<&syntax::FileSyntax>) -> El {
    let m = colors();
    let tint = diff::tint(line.kind);
    let other = line.pair.and_then(|i| hunk.lines.get(i));
    let marks = match (line.kind, other) {
        (LineKind::Removed, Some(new)) => words(&line.text, &new.text).0,
        (LineKind::Added, Some(old)) => words(&old.text, &line.text).1,
        _ => Vec::new(),
    };
    let sign = match line.kind {
        LineKind::Added => "+",
        LineKind::Removed => "−",
        LineKind::Context => "",
    };
    let color = tint.as_ref().map_or(m.fg_faint, |t| t.sign);
    let drawn = model::LineView {
        changes: &marks,
        ..model::LineView::from(line)
    };
    let code = diff::code_text(&drawn, tint.as_ref(), painted, ty::MONO.lh(20.0));
    let sign = text(sign).font(ty::MONO).color(color);
    let row = row()
        .key(key)
        .w_full()
        .min_h(20.0)
        .items_start()
        .child(row().w(32.0).h(20.0).center().a11y_hidden().child(sign))
        .child(
            code.wrap()
                .selectable(true)
                .pr(16.0)
                .grow(1.0)
                .shrink()
                .min_w(0.0),
        );
    match tint {
        Some(tint) => row.fill(tint.line),
        None => row,
    }
}

// ---------------------------------------------------------------------------
// Words

/// Marks with this many unchanged words or fewer between them read as one: a rewritten sentence shares an "it" and a
/// "the" with the old one, and marking around those hides it.
const JOINED_OVER: usize = 2;
/// A line that keeps less than one word in this many is a new line, which its colour says already.
const KEEPS_ONE_IN: usize = 4;
/// Comparing takes the product of both lengths, so past this the middle counts as changed whole.
const MOST_PAIRS: usize = 400_000;

type Marks = Vec<Range<usize>>;

/// The words that `new` has instead of those of `old`, as byte ranges of each.
fn words(old: &str, new: &str) -> (Marks, Marks) {
    let (a, b) = (tokens(old), tokens(new));
    let same = |(x, y): &(&&str, &&str)| x == y;
    let head = a.iter().zip(&b).take_while(same).count();
    let (a_rest, b_rest) = (&a[head..], &b[head..]);
    let tail = a_rest.iter().rev().zip(b_rest.iter().rev());
    let tail = tail.take_while(same).count();
    let a_mid = &a_rest[..a_rest.len() - tail];
    let b_mid = &b_rest[..b_rest.len() - tail];
    let ops: Vec<(Op, &str)> = if a_mid.len() * b_mid.len() > MOST_PAIRS {
        let gone = a_mid.iter().map(|t| (Op::Del, *t));
        gone.chain(b_mid.iter().map(|t| (Op::Add, *t))).collect()
    } else {
        script(a_mid, b_mid)
    };
    let start: usize = a[..head].iter().map(|t| t.len()).sum();
    let (mut at_old, mut at_new) = (start, start);
    let (mut gone, mut came) = (Marks::new(), Marks::new());
    let mut kept = a[..head].iter().chain(&a[a.len() - tail..]);
    let mut kept = kept.by_ref().filter(|t| is_word(t)).count();
    for (op, token) in ops {
        let n = token.len();
        if op != Op::Add {
            if op == Op::Del {
                push(&mut gone, at_old..at_old + n);
            }
            at_old += n;
        }
        if op != Op::Del {
            if op == Op::Add {
                push(&mut came, at_new..at_new + n);
            }
            at_new += n;
        }
        kept += usize::from(op == Op::Same && is_word(token));
    }
    let most = [&a, &b].map(|side| side.iter().filter(|t| is_word(t)).count());
    if kept * KEEPS_ONE_IN < most[0].max(most[1]) {
        return (Marks::new(), Marks::new());
    }
    (joined(old, gone), joined(new, came))
}

fn push(marks: &mut Marks, one: Range<usize>) {
    match marks.last_mut() {
        Some(last) if last.end == one.start => last.end = one.end,
        _ => marks.push(one),
    }
}

/// `marks` of `line` without the spaces at their ends, and with those that nearly touch made one.
fn joined(line: &str, marks: Marks) -> Marks {
    let mut out = Marks::new();
    for mark in marks {
        let said = &line[mark.clone()];
        let start = mark.start + said.len() - said.trim_start().len();
        let end = mark.start + said.trim_end().len();
        if start >= end {
            continue;
        }
        match out.last_mut() {
            Some(last) if word_count(&line[last.end..start]) <= JOINED_OVER => last.end = end,
            _ => out.push(start..end),
        }
    }
    out
}

fn word_count(s: &str) -> usize {
    tokens(s).into_iter().filter(|t| is_word(t)).count()
}

fn in_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn is_word(token: &str) -> bool {
    token.starts_with(in_word)
}

/// `s` cut into words, runs of spaces, and single other signs.
fn tokens(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = s;
    while let Some(first) = rest.chars().next() {
        let run = |same: fn(char) -> bool| rest.find(|c| !same(c)).unwrap_or(rest.len());
        let n = match first {
            c if in_word(c) => run(in_word),
            c if c.is_whitespace() => run(char::is_whitespace),
            c => c.len_utf8(),
        };
        let (token, after) = rest.split_at(n);
        out.push(token);
        rest = after;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The marked words of each side.
    fn marked<'a>(old: &'a str, new: &'a str) -> (Vec<&'a str>, Vec<&'a str>) {
        let (gone, came) = words(old, new);
        let of = |s: &'a str, marks: Marks| marks.into_iter().map(|r| &s[r]).collect();
        (of(old, gone), of(new, came))
    }

    #[test]
    fn two_changes_in_a_paragraph_are_marked_apart() {
        let old = "It gives up after 5 seconds because the dashboard shows an error at 10. A late call is not retried.";
        let new = "It gives up after 8 seconds because the dashboard shows an error at 10. A late call is retried twice.";
        assert_eq!(
            marked(old, new),
            (vec!["5", "not retried"], vec!["8", "retried twice"])
        );
        let old = "| `LEDGER_RETRIES` | `2` | Retries on 503 before giving up |";
        let new = "| `LEDGER_RETRIES` | `3` | Retries on 503 and on timeouts before giving up |";
        assert_eq!(marked(old, new), (vec!["2"], vec!["3", "and on timeouts"]));
    }

    #[test]
    fn a_rewritten_sentence_is_one_mark_and_a_new_line_none() {
        let old = "Refunds run in batches of 50 at a time. The sweeper finds late calls by their key and settles them before the report.";
        let new = "Refunds run in batches of 50 at a time. Each call is sent again with the same key, so the ledger books it once.";
        let (gone, came) = marked(old, new);
        assert_eq!((gone.len(), came.len()), (1, 1), "{gone:?} {came:?}");
        assert!(gone[0].starts_with("The sweeper") && came[0].starts_with("Each call"));
        let new = "Nothing here is as it was: look at the client's log first, then ask.";
        assert_eq!(marked(old, new), (vec![], vec![]));
    }

    #[test]
    fn marks_stand_on_whole_characters_at_any_length() {
        assert_eq!(
            marked("wartet é 5 s", "wartet é 8 s"),
            (vec!["5"], vec!["8"])
        );
        assert_eq!(marked("", ""), (vec![], vec![]));
        assert_eq!(marked("same", "same"), (vec![], vec![]));
        let long = "word, ".repeat(20_000);
        let start = std::time::Instant::now();
        words(&format!("{long}a {long}"), &format!("{long}b c {long}"));
        words(&long, &"other. ".repeat(20_000));
        assert!(start.elapsed().as_secs() < 2);
    }

    #[test]
    fn a_part_knows_its_section_and_code_is_coloured_as_code() {
        let old = "# Home\n\nHi.\n\n```sh\n# not a heading\nrun\n```\n\nIt waits 5 s.\n";
        let new = old.replace("5 s", "8 s");
        let f = crate::views::autowiki::history::page_diff("Home", old, &new, 1);
        assert!(f.head.is_some(), "or colours start over at a gap");
        let page: Vec<String> = new.lines().map(str::to_owned).collect();
        assert_eq!(markup::section(&page, 10).as_deref(), Some("Home"));
        assert_eq!(markup::section(&page, 0), None);
    }
}
