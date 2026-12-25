//! Finding a source's words in its text. Only words count: case, punctuation, comment signs, line breaks and
//! Markdown marks don't.

use crate::wiki::text::within;
use std::ops::{Range, RangeInclusive};

/// A shorter quote could stand anywhere.
const MIN_WORDS: usize = 3;
/// A longer one, in characters, is no quote.
const MAX_LENGTH: usize = 2_000;
/// How many lines the parts of a shortened quote may span.
const PARTS_WITHIN: u32 = 12;

/// A text's words, each with its line.
pub struct Words(Vec<Word>);

struct Word {
    text: String,
    /// From 1.
    line: u32,
    /// In a link's target or a tag, which a rendered text doesn't show.
    hidden: bool,
    /// Where it stands can state a reason.
    states: bool,
}

impl Words {
    /// The words of `text`. Those in `stating` (byte ranges, in order) can state a reason.
    pub fn new(text: &str, stating: &[Range<usize>]) -> Words {
        let hidden = hidden(text);
        let mut words: Vec<Word> = Vec::new();
        let mut line = 1;
        // Whether the next letter belongs to the last word.
        let mut open = false;
        for (at, c) in text.char_indices() {
            if c == '\n' {
                line += 1;
            }
            if matches!(c, '\'' | '’') {
                continue;
            }
            if !c.is_alphanumeric() {
                open = false;
                continue;
            }
            // Scripts without spaces: every character is a word.
            let alone = matches!(c as u32, 0x2e80..=0x9fff | 0xac00..=0xd7af | 0xf900..=0xfaff);
            if !open || alone {
                words.push(Word {
                    text: String::new(),
                    line,
                    hidden: within(&hidden, at),
                    states: within(stating, at),
                });
            }
            open = !alone;
            if let Some(word) = words.last_mut() {
                word.text.extend(c.to_lowercase());
            }
        }
        Words(words)
    }

    /// The lines of every place that has the words of `quote` and can state a reason.
    pub fn find(&self, quote: &Quote) -> Vec<RangeInclusive<u32>> {
        [false, true]
            .into_iter()
            .map(|shown_only| {
                let here: Vec<&Word> = self
                    .0
                    .iter()
                    .filter(|w| !(shown_only && w.hidden))
                    .collect();
                let whole = places(&here, &[quote.words(shown_only)]);
                match whole.is_empty() && quote.0.len() > 1 {
                    true => places(&here, &quote.parts(shown_only)),
                    false => whole,
                }
            })
            .find(|found| !found.is_empty())
            .unwrap_or_default()
    }
}

/// Words a job says a source holds, in the parts that "…" leaves of them.
pub struct Quote(Vec<Words>);

impl Quote {
    /// `None` when it's too short to prove anything, or far too long.
    pub fn new(text: &str) -> Option<Quote> {
        if text.chars().count() > MAX_LENGTH {
            return None;
        }
        let parts: Vec<Words> = text
            .replace('…', "...")
            .split("...")
            .map(|part| Words::new(part, &[]))
            .filter(|part| !part.0.is_empty())
            .collect();
        let count: usize = parts.iter().map(|p| p.0.len()).sum();
        (count >= MIN_WORDS).then_some(Quote(parts))
    }

    fn parts(&self, shown_only: bool) -> Vec<Vec<&str>> {
        self.0
            .iter()
            .map(|part| {
                let shown = part.0.iter().filter(|w| !(shown_only && w.hidden));
                shown.map(|w| w.text.as_str()).collect()
            })
            .collect()
    }

    fn words(&self, shown_only: bool) -> Vec<&str> {
        self.parts(shown_only).concat()
    }
}

/// The lines of every place in `here` that has all `parts` in order.
fn places(here: &[&Word], parts: &[Vec<&str>]) -> Vec<RangeInclusive<u32>> {
    // A shortened quote's next part is looked for in this many words: one line can hold a whole file.
    const REACH: usize = 400;
    // One word on its own proves nothing, not even beside others.
    if parts.len() > 1 && parts.iter().any(|p| p.len() < 2) {
        return Vec::new();
    }
    let found: Vec<Vec<usize>> = parts.iter().map(|part| starts(here, part)).collect();
    let Some((first, rest)) = found.split_first() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for start in first {
        let from = here[*start].line;
        let mut end = start + parts[0].len();
        let all = rest.iter().zip(&parts[1..]).all(|(starts, part)| {
            let next = starts.get(starts.partition_point(|at| *at < end));
            let near = |at: &&usize| **at < end + REACH && here[**at].line < from + PARTS_WITHIN;
            next.filter(near).map(|at| end = at + part.len()).is_some()
        });
        let to = here[end - 1].line;
        if all && (rest.is_empty() || to < from + PARTS_WITHIN) {
            out.push(from..=to);
        }
    }
    out
}

/// Where the words `part` stand in a row in `here`, in order. Reads each word once however often `part` repeats itself
/// (Knuth, Morris and Pratt's search): the text and the quote are both a stranger's.
fn starts(here: &[&Word], part: &[&str]) -> Vec<usize> {
    if part.is_empty() {
        return Vec::new();
    }
    // Beside `part`: how many of its first words also end there, so a search that fails goes on with those.
    let mut back = vec![0; part.len()];
    for i in 1..part.len() {
        let mut same: usize = back[i - 1];
        while same > 0 && part[i] != part[same] {
            same = back[same - 1];
        }
        back[i] = same + usize::from(part[i] == part[same]);
    }
    let mut out = Vec::new();
    let mut have = 0;
    for (i, word) in here.iter().enumerate() {
        if !word.states {
            have = 0;
            continue;
        }
        while have > 0 && (have == part.len() || word.text != part[have]) {
            have = back[have - 1];
        }
        have += usize::from(word.text == part[have]);
        if have == part.len() {
            out.push(i + 1 - have);
        }
    }
    out
}

/// The bytes of link targets and tags. A comment (`<!-- -->`) is neither.
fn hidden(text: &str) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut at = 0;
    while let Some(open) = text[at..].find(['<', ']']).map(|i| at + i) {
        let rest = &text[open..];
        let tag = rest
            .strip_prefix('<')
            .is_some_and(|name| name.starts_with(|c: char| c == '/' || c.is_ascii_alphabetic()));
        let close = if rest.starts_with("](") {
            ')'
        } else if tag {
            '>'
        } else {
            at = open + 1;
            continue;
        };
        let line = rest
            .char_indices()
            .take(300)
            .take_while(|(_, c)| *c != '\n');
        let end = line.filter(|(_, c)| *c == close).map(|(end, _)| end).next();
        at = open + end.map_or(1, |end| end + 1);
        if at > open + 1 {
            out.push(open..at);
        }
    }
    out
}
