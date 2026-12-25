//! Two versions of a page's text, and the small replacements that lead from one to the other. Pure.

use crate::wiki::proposal::{Change, apply};
use crate::wiki::text::{UnitKind, units};
use std::ops::Range;

/// The most pairs of units compared. Past that, everything between the first and the last difference is one hunk.
const PAIRS: usize = 4_000_000;

/// Bytes `old` of the old text became bytes `new` of the new one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hunk {
    pub old: Range<usize>,
    pub new: Range<usize>,
}

/// What changed between two texts, in whole units ([`units`]) and in order.
pub fn hunks(old: &str, new: &str) -> Vec<Hunk> {
    let (a, b) = (units(old), units(new));
    let same = |i: usize, j: usize| old[a[i].1.clone()] == new[b[j].1.clone()];
    let most = a.len().min(b.len());
    let head = (0..most).take_while(|i| same(*i, *i)).count();
    let tail = (0..most - head)
        .take_while(|i| same(a.len() - 1 - i, b.len() - 1 - i))
        .count();
    let (n, m) = (a.len() - tail - head, b.len() - tail - head);
    // best[i][j]: how much of the units from `i` and from `j` on can stay. A sentence counts for more than its layout.
    let wide = m + 1;
    let mut best = Vec::new();
    if n.saturating_mul(m) <= PAIRS {
        best = vec![0_u32; (n + 1) * wide];
        for i in (0..n).rev() {
            for j in (0..m).rev() {
                let skip = best[(i + 1) * wide + j].max(best[i * wide + j + 1]);
                best[i * wide + j] = match same(head + i, head + j) {
                    true => skip.max(best[(i + 1) * wide + j + 1] + weight(a[head + i].0)),
                    false => skip,
                };
            }
        }
    }
    let at = |units: &[(UnitKind, Range<usize>)], i: usize, len: usize| {
        units.get(i).map_or(len, |(_, unit)| unit.start)
    };
    let mut out = Vec::new();
    let (mut i, mut j) = (0, 0);
    let mut from = (0, 0);
    loop {
        let end = i == n && j == m;
        let stays = !end
            && i < n
            && j < m
            && !best.is_empty()
            && same(head + i, head + j)
            && best[i * wide + j] == best[(i + 1) * wide + j + 1] + weight(a[head + i].0);
        if (end || stays) && from != (i, j) {
            out.push(Hunk {
                old: at(&a, head + from.0, old.len())..at(&a, head + i, old.len()),
                new: at(&b, head + from.1, new.len())..at(&b, head + j, new.len()),
            });
        }
        if end {
            return out;
        }
        if stays {
            (i, j) = (i + 1, j + 1);
            from = (i, j);
        } else if best.is_empty() {
            (i, j) = (n, m);
        } else if j == m || i < n && best[(i + 1) * wide + j] >= best[i * wide + j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }
}

fn weight(kind: UnitKind) -> u32 {
    match kind {
        UnitKind::Layout => 1,
        _ => 4,
    }
}

/// Where `changes`, which [`apply`] makes, stand in `body` and in the text they make: in order, each beside its index in
/// `changes`, and without the units that it only repeats. `None` when they can't be made.
pub fn made(body: &str, changes: &[Change]) -> Option<Vec<(Hunk, usize)>> {
    apply(body, changes)?;
    let mut places: Vec<(usize, usize)> = changes
        .iter()
        .enumerate()
        .filter_map(|(i, change)| Some((body.find(&change.old)?, i)))
        .collect();
    places.sort();
    let ends: Vec<usize> = units(body).into_iter().map(|(_, unit)| unit.end).collect();
    let mut moved = Shift(0);
    let mut out = Vec::new();
    for (start, i) in places {
        let Change { old, new, .. } = &changes[i];
        let (whole, end) = (moved, start + old.len());
        let head = same_start(old, new);
        let tail = same_end(&old[head..], &new[head..]);
        // Out to the ends of its units, but not past the change itself.
        let before = ends[..ends.partition_point(|at| *at <= start + head)].last();
        let first = before.map_or(start, |at| start.max(*at));
        let after = ends.get(ends.partition_point(|at| *at < end - tail));
        let last = after.map_or(end, |at| end.min(*at)).max(first);
        moved.add(old.len(), new.len());
        out.push((
            Hunk {
                old: first..last,
                new: whole.of(first)..moved.of(last),
            },
            i,
        ));
    }
    Some(out)
}

/// `old` with `hunks` made, which lead to `new`.
pub fn with(old: &str, new: &str, hunks: &[Hunk]) -> String {
    let mut out = String::with_capacity(new.len());
    let mut from = 0;
    for hunk in hunks {
        out.push_str(&old[from..hunk.old.start]);
        out.push_str(&new[hunk.new.clone()]);
        from = hunk.old.end;
    }
    out + &old[from..]
}

/// How many bytes `a` and `b` start with in common, in whole characters.
fn same_start(a: &str, b: &str) -> usize {
    let pairs = a.chars().zip(b.chars());
    pairs
        .take_while(|(a, b)| a == b)
        .map(|(c, _)| c.len_utf8())
        .sum()
}

fn same_end(a: &str, b: &str) -> usize {
    let pairs = a.chars().rev().zip(b.chars().rev());
    pairs
        .take_while(|(a, b)| a == b)
        .map(|(c, _)| c.len_utf8())
        .sum()
}

/// How far text has moved after some changes.
#[derive(Clone, Copy)]
struct Shift(isize);

impl Shift {
    fn add(&mut self, old: usize, new: usize) {
        self.0 += new as isize - old as isize;
    }

    fn of(self, at: usize) -> usize {
        at.saturating_add_signed(self.0)
    }
}

/// `range` of the text that `hunks` made, in the text they were made in. An end inside a hunk goes to the hunk's.
pub fn back(hunks: &[Hunk], range: &Range<usize>) -> Range<usize> {
    let mut moved = Shift(0);
    let (mut start, mut end) = (None, None);
    for hunk in hunks {
        if start.is_none() && range.start < hunk.new.end.max(hunk.new.start + 1) {
            start = Some(moved.of(range.start).min(hunk.old.start));
        }
        if end.is_none() && range.end <= hunk.new.start {
            end = Some(moved.of(range.end));
        } else if end.is_none() && range.end <= hunk.new.end {
            end = Some(hunk.old.end);
        }
        moved.add(hunk.new.len(), hunk.old.len());
    }
    let start = start.unwrap_or_else(|| moved.of(range.start));
    start..end.unwrap_or_else(|| moved.of(range.end)).max(start)
}

/// A change made of some of two steps' hunks, by their indexes.
#[derive(Debug, PartialEq, Eq)]
pub struct Joined {
    pub hunk: Hunk,
    pub first: Vec<usize>,
    pub second: Vec<usize>,
}

/// The changes that lead straight from the first text to the third. `first` leads to the second text and `second` on from
/// there. Hunks of the two steps that touch are one change.
pub fn joined(first: &[Hunk], second: &[Hunk]) -> Vec<Joined> {
    let mut out = Vec::new();
    let (mut i, mut j) = (0, 0);
    let (mut to_first, mut to_third) = (Shift(0), Shift(0));
    while i < first.len() || j < second.len() {
        // The bytes of the second text that this change is about.
        let starts = [
            first.get(i).map(|h| h.new.start),
            second.get(j).map(|h| h.old.start),
        ];
        let start = starts.into_iter().flatten().min().unwrap_or(0);
        let mut end = start;
        let (from, was) = ((i, j), (to_first, to_third));
        loop {
            // Hunks of one step never overlap. Where the change ends, only one of the other step carries it on.
            let (a, b) = (i - from.0, j - from.1);
            let joins =
                |at: usize, others: usize| at < end || at == end && (others > 0 || a + b == 0);
            if let Some(hunk) = first.get(i).filter(|h| joins(h.new.start, b)) {
                end = end.max(hunk.new.end);
                to_first.add(hunk.new.len(), hunk.old.len());
                i += 1;
            } else if let Some(hunk) = second.get(j).filter(|h| joins(h.old.start, a)) {
                end = end.max(hunk.old.end);
                to_third.add(hunk.old.len(), hunk.new.len());
                j += 1;
            } else {
                break;
            }
        }
        out.push(Joined {
            hunk: Hunk {
                old: was.0.of(start)..to_first.of(end),
                new: was.1.of(start)..to_third.of(end),
            },
            first: (from.0..i).collect(),
            second: (from.1..j).collect(),
        });
    }
    out
}

/// A hunk and what is known about it.
#[derive(Clone, Debug)]
pub struct Piece {
    pub hunk: Hunk,
    pub pr: Option<u32>,
    pub sources: Vec<String>,
}

/// `pieces`, which lead from `old` to `new`, as changes that each match `old` exactly once. Where a piece's own text
/// doesn't, it takes in text beside it, and the next piece too when that isn't enough.
pub fn changes(old: &str, new: &str, pieces: Vec<Piece>) -> Vec<Change> {
    let mut ends: Vec<usize> = units(old).into_iter().map(|(_, unit)| unit.start).collect();
    ends.push(old.len());
    let mut out: Vec<Piece> = Vec::new();
    let mut left: Vec<Piece> = pieces.into_iter().rev().collect();
    while let Some(piece) = left.pop() {
        let lowest = out.last().map_or(0, |p| p.hunk.old.end);
        let highest = left.last().map_or(old.len(), |p| p.hunk.old.start);
        match widened(old, &piece.hunk, lowest..highest, &ends) {
            Some(hunk) => out.push(Piece { hunk, ..piece }),
            // It has all the text there is between its neighbours.
            None => match left
                .pop()
                .map(|next| (true, next))
                .or_else(|| out.pop().map(|p| (false, p)))
            {
                Some((true, next)) => left.push(both(piece, next)),
                Some((false, before)) => left.push(both(before, piece)),
                // An empty page: nothing in it can be matched.
                None => return Vec::new(),
            },
        }
    }
    out.into_iter()
        .map(|Piece { hunk, pr, sources }| Change {
            old: old[hunk.old].to_owned(),
            new: new[hunk.new].to_owned(),
            pr,
            sources,
        })
        .collect()
}

/// Two pieces, and what stands between them, as one.
fn both(a: Piece, b: Piece) -> Piece {
    let mut sources = a.sources;
    for id in b.sources {
        if !sources.contains(&id) {
            sources.push(id);
        }
    }
    Piece {
        hunk: Hunk {
            old: a.hunk.old.start..b.hunk.old.end,
            new: a.hunk.new.start..b.hunk.new.end,
        },
        pr: b.pr.or(a.pr),
        sources,
    }
}

/// `hunk` with as much of the text beside it, within `room`, as makes its old text stand once. `ends`: where that text
/// may be cut.
fn widened(old: &str, hunk: &Hunk, room: Range<usize>, ends: &[usize]) -> Option<Hunk> {
    let (mut start, mut end) = (hunk.old.start, hunk.old.end);
    let mut step = 1;
    for round in 0.. {
        if once(old, &old[start..end]) {
            break;
        }
        if start == room.start && end == room.end {
            return None;
        }
        // One unit at a time first, then more: a page may repeat one line a thousand times.
        step = if round < 8 { 1 } else { step * 2 };
        if (round % 2 == 0 || end == room.end) && start > room.start {
            let at = ends.partition_point(|at| *at < start);
            start = at
                .checked_sub(step)
                .map_or(room.start, |at| ends[at].max(room.start));
        } else {
            let at = ends.partition_point(|at| *at <= end) + step - 1;
            end = ends.get(at).map_or(room.end, |at| (*at).min(room.end));
        }
    }
    Some(Hunk {
        new: hunk.new.start - (hunk.old.start - start)..hunk.new.end + (end - hunk.old.end),
        old: start..end,
    })
}

/// Whether `part` stands in `text` exactly once, as [`apply`] counts.
fn once(text: &str, part: &str) -> bool {
    let (Some(first), Some(c)) = (text.find(part), part.chars().next()) else {
        return false;
    };
    !text[first + c.len_utf8()..].contains(part)
}
