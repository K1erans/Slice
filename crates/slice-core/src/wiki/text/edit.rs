//! Changing sentences of a page, and tidying what is around a removed one so the text still reads properly.

use super::{Kind, Part, ends_with_bar, markers_in, parts, plain};
use std::collections::BTreeMap;

/// What happens to a sentence.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Change {
    pub becomes: Becomes,
    /// Ids whose markers it gets, besides those it has.
    pub cite: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Becomes {
    #[default]
    Same,
    /// Other words, markers included.
    Text(String),
    Gone,
}

/// What [`edit`] made.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Edited {
    pub body: String,
    /// Every sentence of the old body as it reads now. `None`: it's gone.
    pub sentences: Vec<Option<String>>,
    /// Sentences that nobody asked to remove, each with the one whose removal took it along.
    pub dropped: Vec<(usize, usize)>,
    /// Code blocks that went with the lead-in that introduced them, each with that lead-in.
    pub blocks: Vec<(String, usize)>,
}

/// Makes `changes` to the sentences of `body`, by their place from 0. Code blocks are never changed.
///
/// A removed sentence takes with it a list, table or heading it leaves empty and a lead-in ("These do:") it leaves
/// without anything to introduce. A removed lead-in takes what it introduced: under "Never do these:" a list says the
/// opposite of what it says alone. Markers move to a sentence that relied on them.
pub fn edit(body: &str, changes: &BTreeMap<usize, Change>) -> Edited {
    edit_beside(body, changes, &[])
}

/// As [`edit`], without tidying the words or markers of a sentence that `stays` marks. A removed sentence can still
/// take such a one along: see [`Edited::dropped`].
pub fn edit_beside(body: &str, changes: &BTreeMap<usize, Change>, stays: &[bool]) -> Edited {
    let mut page = Draft::new(body, stays);
    for (n, change) in changes {
        page.change(*n, change);
    }
    if page.now.iter().any(Option::is_none) {
        page.drop_introduced();
        page.move_markers();
        page.drop_connectives();
        page.drop_block_starts();
        page.drop_introduced();
        page.outdent_children();
        page.drop_empty_tables();
        page.drop_lead_ins();
        page.drop_empty_headings();
        page.dropped.sort();
    }
    Edited {
        body: page.render(),
        sentences: page.now,
        dropped: page.dropped,
        blocks: page.blocks,
    }
}

/// Whether the last sentence of part `at` ends in ":" and introduces what follows it: a list, a table or a code block.
pub fn is_lead_in(body: &str, parts: &[Part], at: usize) -> bool {
    let last = parts[at].sentences.last();
    last.is_some_and(|s| ends_in_colon(&body[s.clone()])) && !introduces(body, parts, at).is_empty()
}

/// The parts that part `at` introduces when it ends in ":": the list, table or code block after it, or an item's deeper
/// items and code. Code between the items of a list belongs to it, and so does what stands inside them. The list ends at an
/// item left of both its first one and the lead-in.
fn introduces(body: &str, parts: &[Part], at: usize) -> Vec<usize> {
    let next = |from: usize| (from..parts.len()).find(|i| parts[*i].kind != Kind::Blank);
    let mut out: Vec<usize> = Vec::new();
    let mut from = at + 1;
    while let Some(i) = next(from) {
        let in_list = |out: &[usize]| {
            let last = out.last().map(|last| &parts[*last]);
            out.first()
                .is_some_and(|f| matches!(parts[*f].kind, Kind::Item(_)))
                && (indent(&body[parts[i].span.clone()]) > 0
                    || last
                        .and_then(|part| part.sentences.last())
                        .is_some_and(|s| ends_in_colon(&body[s.clone()])))
        };
        let source = &body[parts[i].span.clone()];
        // Deeper than an item of the list it is in one.
        let in_item = || {
            let mut items = out.iter().filter_map(|part| match parts[*part].kind {
                Kind::Item(indent) => Some(indent),
                _ => None,
            });
            items.any(|item| indent(source) > item)
        };
        // An item that goes on with the list the first one began.
        let goes_on = |i: usize| {
            let Some(Kind::Item(first)) = out.first().map(|first| parts[*first].kind) else {
                return false;
            };
            match (parts[at].kind, parts[i].kind) {
                (Kind::Item(own), Kind::Item(item)) => item > own,
                (_, Kind::Item(item)) => item >= first.min(indent(&body[parts[at].span.clone()])),
                _ => false,
            }
        };
        let in_table = i == from
            && matches!(out.last(), Some(p) if matches!(parts[*p].kind, Kind::TableHead | Kind::Row));
        let belongs = match (parts[at].kind, parts[i].kind) {
            (Kind::Item(own), Kind::Item(indent)) => indent > own,
            (Kind::Item(own), Kind::Code) => {
                out.is_empty() || indent(source) > own || next(i + 1).is_some_and(goes_on)
            }
            (Kind::Paragraph, Kind::Item(_)) => out.is_empty() || goes_on(i),
            (Kind::Paragraph, Kind::Code) => {
                out.is_empty() || in_list(&out) || next(i + 1).is_some_and(goes_on)
            }
            (Kind::Paragraph, Kind::TableHead) if out.is_empty() => true,
            (Kind::Paragraph | Kind::Item(_), Kind::TableHead) => in_item(),
            (Kind::Paragraph | Kind::Item(_), Kind::Row) => in_table,
            (Kind::Paragraph | Kind::Item(_), Kind::Paragraph) => in_item(),
            _ => false,
        };
        if !belongs {
            break;
        }
        out.push(i);
        from = i + 1;
    }
    out
}

fn indent(source: &str) -> usize {
    source.len() - source.trim_start().len()
}

struct Draft<'a> {
    body: &'a str,
    parts: Vec<Part>,
    /// The number of each part's first sentence.
    first: Vec<usize>,
    /// The part of each sentence.
    part_of: Vec<usize>,
    /// Every sentence as it reads now.
    now: Vec<Option<String>>,
    /// Beside `parts`: nothing is left of it.
    gone: Vec<bool>,
    /// Beside `parts`: how many spaces a list item moves left.
    outdent: Vec<usize>,
    dropped: Vec<(usize, usize)>,
    blocks: Vec<(String, usize)>,
    /// By sentence: its words and markers aren't tidied.
    stays: &'a [bool],
}

impl<'a> Draft<'a> {
    fn new(body: &'a str, stays: &'a [bool]) -> Self {
        let parts = parts(body);
        let mut first = Vec::new();
        let mut part_of = Vec::new();
        let mut now = Vec::new();
        for (i, part) in parts.iter().enumerate() {
            first.push(now.len());
            part_of.extend(part.sentences.iter().map(|_| i));
            now.extend(
                part.sentences
                    .iter()
                    .map(|s| Some(body[s.clone()].to_owned())),
            );
        }
        Draft {
            body,
            gone: vec![false; parts.len()],
            outdent: vec![0; parts.len()],
            parts,
            first,
            part_of,
            now,
            dropped: Vec::new(),
            blocks: Vec::new(),
            stays,
        }
    }

    fn stays(&self, n: usize) -> bool {
        self.stays.get(n) == Some(&true)
    }

    fn change(&mut self, n: usize, change: &Change) {
        if n >= self.now.len() {
            return;
        }
        match &change.becomes {
            Becomes::Same => {}
            Becomes::Text(text) => self.now[n] = Some(text.clone()),
            Becomes::Gone => self.remove(n),
        }
        for id in &change.cite {
            self.cite(n, id);
        }
    }

    fn remove(&mut self, n: usize) {
        self.now[n] = None;
        let part = self.part_of[n];
        self.gone[part] = self.members(part).all(|n| self.now[n].is_none());
    }

    fn cite(&mut self, n: usize, id: &str) {
        let row = self.parts[self.part_of[n]].kind == Kind::Row;
        if let Some(text) = &mut self.now[n] {
            add_marker(text, id, row);
        }
    }

    /// The sentences of a part.
    fn members(&self, part: usize) -> std::ops::Range<usize> {
        self.first[part]..self.first[part] + self.parts[part].sentences.len()
    }

    /// A sentence as it was.
    fn was(&self, n: usize) -> &'a str {
        let part = self.part_of[n];
        &self.body[self.parts[part].sentences[n - self.first[part]].clone()]
    }

    fn old_ids(&self, n: usize) -> Vec<&'a str> {
        markers_in(self.was(n))
            .into_iter()
            .map(|(_, id)| id)
            .collect()
    }

    fn has_marker(&self, n: usize) -> bool {
        self.now[n]
            .as_ref()
            .is_some_and(|text| !markers_in(text).is_empty())
    }

    /// Removes sentence `n` because `cause` went.
    fn drop(&mut self, n: usize, cause: usize) {
        let cause = self.root(cause);
        self.remove(n);
        self.dropped.push((n, cause));
    }

    /// The change that took the removed sentence `n` along, or itself.
    fn root(&self, n: usize) -> usize {
        let along = self.dropped.iter().find(|(gone, _)| *gone == n);
        along.map_or(n, |(_, cause)| *cause)
    }

    fn introduces(&self, part: usize) -> Vec<usize> {
        introduces(self.body, &self.parts, part)
    }

    /// What a removed lead-in introduced goes with it.
    fn drop_introduced(&mut self) {
        for part in 0..self.parts.len() {
            let Some(lead) = self.members(part).last() else {
                continue;
            };
            if self.now[lead].is_some() || !ends_in_colon(self.was(lead)) {
                continue;
            }
            for i in self.introduces(part) {
                if self.gone[i] {
                    continue;
                }
                for n in self.members(i) {
                    if self.now[n].is_some() {
                        self.drop(n, lead);
                    }
                }
                if self.parts[i].kind == Kind::Code {
                    let code = self.body[self.parts[i].span.clone()].trim().to_owned();
                    self.blocks.push((code, self.root(lead)));
                }
                self.gone[i] = true;
            }
        }
    }

    /// A sentence that would open a code block, a list or a heading where the removed ones before it stood goes too: it
    /// would swallow or change what comes after it.
    fn drop_block_starts(&mut self) {
        for part in 0..self.parts.len() {
            let kind = self.parts[part].kind;
            if !matches!(kind, Kind::Paragraph | Kind::Item(_)) {
                continue;
            }
            let quote = |text: &str| text.trim_start().starts_with('>');
            let was = quote(&self.body[self.parts[part].span.clone()]);
            while let Some(first) = self.members(part).find(|n| self.now[*n].is_some()) {
                if first == self.first[part] && self.now[first].as_deref() == Some(self.was(first))
                {
                    break;
                }
                let now = self.part(part);
                let stays =
                    quote(&now) == was && matches!(&parts(&now)[..], [one] if one.kind == kind);
                let cause = (0..first).rfind(|n| self.now[*n].is_none());
                let Some(cause) = cause.filter(|_| !stays) else {
                    break;
                };
                self.drop(first, cause);
            }
        }
    }

    fn move_markers(&mut self) {
        for part in 0..self.parts.len() {
            let members = self.members(part);
            let removed: Vec<usize> = members
                .clone()
                .filter(|n| self.now[*n].is_none() && !self.old_ids(*n).is_empty())
                .collect();
            // Sentences before it without a marker of their own leaned on the next one.
            let mut given = None;
            for n in &removed {
                let before = members.clone().take_while(|m| m < n);
                let last = before.filter(|m| self.now[*m].is_some()).last();
                if let Some(last) = last
                    && !self.stays(last)
                    && given != Some(last)
                    && self.old_ids(last).is_empty()
                {
                    self.cite_all(last, *n);
                    given = Some(last);
                }
            }
        }
    }

    fn cite_all(&mut self, to: usize, from: usize) {
        for id in self.old_ids(from) {
            self.cite(to, id);
        }
    }

    /// "So", "Also," and the like go from a sentence whose predecessor is gone.
    fn drop_connectives(&mut self) {
        for n in 1..self.now.len() {
            if self.now[n - 1].is_some() || self.stays(n) {
                continue;
            }
            let (before, part) = (self.part_of[n - 1], self.part_of[n]);
            let adjacent = before == part
                || (std::mem::discriminant(&self.parts[before].kind)
                    == std::mem::discriminant(&self.parts[part].kind)
                    && self.parts[before + 1..part]
                        .iter()
                        .all(|p| p.kind == Kind::Blank));
            if adjacent
                && let Some(text) = &mut self.now[n]
                && let Some(rest) = without_connective(text)
            {
                *text = rest;
            }
        }
    }

    /// Items under a removed one move up to its place.
    fn outdent_children(&mut self) {
        for i in 0..self.parts.len() {
            let Kind::Item(own) = self.parts[i].kind else {
                continue;
            };
            if !self.gone[i] {
                continue;
            }
            let mut by = None;
            for child in self.introduces(i) {
                if let Kind::Item(indent) = self.parts[child].kind {
                    self.outdent[child] += *by.get_or_insert(indent - own);
                }
            }
        }
    }

    fn drop_empty_tables(&mut self) {
        for i in 0..self.parts.len() {
            if self.parts[i].kind == Kind::TableHead {
                let rows = self.parts[i + 1..]
                    .iter()
                    .take_while(|p| p.kind == Kind::Row)
                    .count();
                self.gone[i] = rows > 0 && self.gone[i + 1..=i + rows].iter().all(|gone| *gone);
            }
        }
    }

    /// From the end, so a lead-in that goes can empty the one above it.
    fn drop_lead_ins(&mut self) {
        for part in (0..self.parts.len()).rev() {
            let last = self.members(part).last();
            let Some((lead, text)) = last
                .and_then(|lead| Some((lead, self.now[lead].clone()?)))
                .filter(|(_, text)| ends_in_colon(text))
            else {
                continue;
            };
            let group = self.introduces(part);
            let Some(cause) = group
                .iter()
                .rev()
                .find_map(|p| self.members(*p).rfind(|n| self.now[*n].is_none()))
                .filter(|_| group.iter().all(|p| self.gone[*p]))
            else {
                continue;
            };
            let after = group.last().map_or(part, |last| *last) + 1;
            let introduces_more = matches!(self.parts[part].kind, Kind::Paragraph)
                && (after..self.parts.len())
                    .find(|i| self.parts[*i].kind != Kind::Blank && !self.gone[*i])
                    .is_some_and(|i| {
                        matches!(
                            self.parts[i].kind,
                            Kind::Item(_) | Kind::TableHead | Kind::Code
                        )
                    });
            if introduces_more {
                continue;
            }
            if self.has_marker(lead) {
                if !self.stays(lead) {
                    let end = text.rfind(':').unwrap_or(0);
                    self.now[lead] = Some(format!("{}.{}", &text[..end], &text[end + 1..]));
                }
            } else {
                self.drop(lead, cause);
            }
        }
    }

    /// From the end, so a heading that goes can empty the one above it.
    fn drop_empty_headings(&mut self) {
        for i in (0..self.parts.len()).rev() {
            let Kind::Heading(level) = self.parts[i].kind else {
                continue;
            };
            let under: Vec<usize> = (i + 1..self.parts.len())
                .take_while(|p| !matches!(self.parts[*p].kind, Kind::Heading(l) if l <= level))
                .filter(|p| self.parts[*p].kind != Kind::Blank)
                .collect();
            self.gone[i] = !under.is_empty() && under.iter().all(|p| self.gone[*p]);
        }
    }

    fn render(&self) -> String {
        let mut out = String::with_capacity(self.body.len());
        let mut numbers = Numbers::default();
        let (mut blank_before, mut cut) = (true, false);
        for (i, part) in self.parts.iter().enumerate() {
            let number = numbers.next(part.kind, &self.body[part.span.clone()], self.gone[i]);
            if self.gone[i] {
                cut = true;
                continue;
            }
            let blank = part.kind == Kind::Blank;
            if blank && blank_before && cut {
                continue;
            }
            blank_before = blank;
            cut &= blank;
            match number {
                Some(number) => {
                    let text = self.part(i);
                    let digits = text.trim_start();
                    let indent = &text[..text.len() - digits.len()];
                    let rest = digits.trim_start_matches(|c: char| c.is_ascii_digit());
                    out.push_str(&format!("{indent}{number}{rest}"));
                }
                None => out.push_str(&self.part(i)),
            }
        }
        if cut {
            let end = out.trim_end().len();
            let newline = match self.body {
                _ if end == 0 => "",
                body if body.ends_with("\r\n") => "\r\n",
                body if body.ends_with('\n') => "\n",
                _ => "",
            };
            out.truncate(end);
            out.push_str(newline);
        }
        out
    }

    /// A part's lines as they read now.
    fn part(&self, i: usize) -> String {
        let part = &self.parts[i];
        let source = &self.body[part.span.clone()];
        let (Some(first), Some(last)) = (part.sentences.first(), part.sentences.last()) else {
            return source.to_owned();
        };
        let mut out = self.body[part.span.start..first.start].to_owned();
        let mut any = false;
        for (k, n) in self.members(i).enumerate() {
            let Some(text) = &self.now[n] else {
                if k == 0 && part.label > 0 {
                    out.push_str(&self.was(n)[..part.label]);
                    any = true;
                }
                continue;
            };
            if any {
                out.push_str(&self.body[part.sentences[k - 1].end..part.sentences[k].start]);
            }
            any = true;
            out.push_str(text);
        }
        out.push_str(&self.body[last.end..part.span.end]);
        if self.outdent[i] == 0 {
            return out;
        }
        out.split_inclusive('\n')
            .map(|line| {
                let indent = line.len() - line.trim_start_matches(' ').len();
                &line[indent.min(self.outdent[i])..]
            })
            .collect()
    }
}

/// Counts numbered list items, so the ones after a removed item close the gap.
#[derive(Default)]
struct Numbers {
    /// One per open level: its indent, the last number, and how many items went.
    open: Vec<(usize, usize, usize)>,
}

impl Numbers {
    /// The number the part starts with from now on, when that changes.
    fn next(&mut self, kind: Kind, source: &str, gone: bool) -> Option<usize> {
        let indent = match kind {
            Kind::Item(indent) => indent,
            Kind::Blank | Kind::Code => return None,
            _ => {
                self.open.clear();
                return None;
            }
        };
        self.open.retain(|(at, ..)| *at <= indent);
        let digits = source.trim_start();
        let digits = &digits[..digits.bytes().take_while(u8::is_ascii_digit).count()];
        let Ok(number) = digits.parse::<usize>() else {
            self.open.retain(|(at, ..)| *at < indent);
            return None;
        };
        let level = match self.open.iter().position(|(at, ..)| *at == indent) {
            Some(i) if self.open[i].1 + 1 == number => i,
            other => {
                if let Some(i) = other {
                    self.open.remove(i);
                }
                self.open.push((indent, number, 0));
                self.open.len() - 1
            }
        };
        let (_, last, removed) = &mut self.open[level];
        *last = number;
        if gone {
            *removed += 1;
            return None;
        }
        (*removed > 0).then(|| number - *removed)
    }
}

/// Puts the marker of `id` at the end of a sentence, or inside a table row's last cell. Nothing when it's there.
fn add_marker(text: &mut String, id: &str, row: bool) {
    let markers = markers_in(text);
    if markers.iter().any(|(_, has)| *has == id) {
        return;
    }
    let end = match markers.last() {
        // Beside the others, when they stand before the full stop.
        Some((last, _)) if !text[last.end..].contains(char::is_alphanumeric) => last.end,
        _ if row && ends_with_bar(text) => text.trim_end().len() - 1,
        _ => text.trim_end().len(),
    };
    let end = text[..end].trim_end().len();
    text.insert_str(end, &format!("[^{id}]"));
}

fn ends_in_colon(sentence: &str) -> bool {
    plain(sentence)
        .trim_end_matches(['*', '_', ' '])
        .ends_with(':')
}

/// `text` without the word at its start that points back at the sentence before it.
fn without_connective(text: &str) -> Option<String> {
    /// These only point back with a comma after them: "However you start it, …".
    const WITH_COMMA: [&str; 22] = [
        "also",
        "so",
        "therefore",
        "thus",
        "hence",
        "however",
        "consequently",
        "as a result",
        "as such",
        "for this reason",
        "for that reason",
        "because of this",
        "because of that",
        "in addition",
        "additionally",
        "moreover",
        "furthermore",
        "still",
        "even so",
        "nevertheless",
        "that said",
        "in turn",
    ];
    const ALONE: [&str; 6] = ["so", "therefore", "thus", "hence", "and", "but"];
    /// "So far", "So that" and the like say something else.
    const NOT_AFTER_SO: [&str; 6] = ["far", "that", "long", "much", "many", "as"];
    let lower = text.to_lowercase();
    // Lowercasing can move byte offsets in some scripts; every word above is ASCII, so compare those bytes only.
    let starts = |word: &str| lower.starts_with(word) && text.is_char_boundary(word.len());
    let rest = WITH_COMMA
        .iter()
        .find(|w| starts(w) && text[w.len()..].starts_with(", "))
        .map(|w| &text[w.len() + 2..])
        .or_else(|| {
            let word = ALONE
                .iter()
                .find(|w| starts(w) && text[w.len()..].starts_with(' '))?;
            let rest = &text[word.len() + 1..];
            let next = rest.split(' ').next().unwrap_or("");
            (!NOT_AFTER_SO.contains(&next)).then_some(rest)
        })?
        .trim_start();
    let first = rest.chars().next()?;
    // A name such as `npm` in code keeps its spelling: only plain words get a capital.
    Some(
        first
            .to_uppercase()
            .chain(rest[first.len_utf8()..].chars())
            .collect(),
    )
}
