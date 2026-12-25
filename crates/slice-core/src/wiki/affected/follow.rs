//! Where cited lines stand after their file changed.

use super::numbered::Numbered;
use crate::wiki::Lines;
use crate::wiki::changes::{EVERYTHING, Hunk};
use crate::wiki::write::lines_hash;

/// Fewer lines than this can read like others by chance.
const TELLING: u32 = 3;
/// The most places of a repeated text that are looked at.
const PLACES: usize = 100;

/// Lines of the old file, in the new one.
pub enum Now {
    /// They read the same, from line `.0` to line `.1`.
    Same(u32, u32),
    /// They don't, and these lines stand in their place. `None`: nothing does, or they weren't there before either.
    Changed(Option<(u32, u32)>),
}

/// `old` is the text the hunks start from.
///
/// Text that stood in the file twice doesn't make up for a changed line: lines only count as moved to a place that a
/// hunk wrote, and a short text only when nothing stands in its old place.
pub fn follow(lines: &Lines, hunks: &[Hunk], old: Option<&Numbered>, new: &Numbered) -> Now {
    let place = place(lines.start, lines.end, hunks, new.count());
    if let Some(at) = place.filter(|at| reads(lines, new, *at).is_some()) {
        return Now::Same(at.0, at.1);
    }
    let Some(cited) = old.and_then(|old| reads(lines, old, (lines.start, lines.end))) else {
        return Now::Changed(None);
    };
    let more = lines.end - lines.start;
    if more + 1 < TELLING && place.is_some() && !hunks.contains(&EVERYTHING) {
        return Now::Changed(place);
    }
    let written = |start: &u32| {
        hunks.iter().map(|hunk| hunk.new).any(|new| {
            new.count > 0
                && new.after < start.saturating_add(more)
                && new.after.saturating_add(new.count) >= *start
        })
    };
    let near = place.map_or(lines.start, |(start, _)| start);
    let moved = new
        .places(cited)
        .take(PLACES)
        .filter(written)
        .min_by_key(|start| start.abs_diff(near));
    match moved {
        Some(start) => Now::Same(start, start + more),
        None => Now::Changed(place),
    }
}

/// The text at `place`, when it is what `lines` cite.
fn reads<'a>(lines: &Lines, text: &'a Numbered, place: (u32, u32)) -> Option<&'a str> {
    let text = text.range(place.0, place.1)?;
    (lines_hash(text) == lines.hash).then_some(text)
}

/// The lines that stand where `start` to `end` stood, in a new file of `count` lines.
fn place(start: u32, end: u32, hunks: &[Hunk], count: u32) -> Option<(u32, u32)> {
    if start == 0 || end < start {
        return None;
    }
    let first = carry(start, hunks, |hunk, above, _| {
        after(hunk) + 1 + above.min(i64::from(hunk.new.count))
    });
    let last = carry(end, hunks, |hunk, _, below| {
        last_new(hunk) - below.min(i64::from(hunk.new.count))
    });
    let (first, last) = match first <= last {
        true => (first, last),
        // Both in a hunk that got shorter.
        false => {
            let holds =
                |h: &&Hunk| h.old.after < start && i64::from(end) <= last_old(h) && h.new.count > 0;
            let hunk = hunks.iter().find(holds)?;
            let line = first.min(last_new(hunk));
            (line, line)
        }
    };
    let last = last.min(i64::from(count));
    let place = (u32::try_from(first).ok()?, u32::try_from(last).ok()?);
    (1 <= place.0 && place.0 <= place.1).then_some(place)
}

fn after(hunk: &Hunk) -> i64 {
    i64::from(hunk.new.after)
}

fn last_old(hunk: &Hunk) -> i64 {
    i64::from(hunk.old.after) + i64::from(hunk.old.count)
}

fn last_new(hunk: &Hunk) -> i64 {
    after(hunk) + i64::from(hunk.new.count)
}

/// `line`'s number after the hunks. `inside` places one that a hunk replaced, by how many of the hunk's old lines are
/// above and below it.
fn carry(line: u32, hunks: &[Hunk], inside: impl Fn(&Hunk, i64, i64) -> i64) -> i64 {
    let line = i64::from(line);
    let mut shift = 0;
    for hunk in hunks {
        if last_old(hunk) >= line {
            let above = line - i64::from(hunk.old.after) - 1;
            if above >= 0 {
                return inside(hunk, above, last_old(hunk) - line);
            }
            break;
        }
        shift = last_new(hunk) - last_old(hunk);
    }
    line + shift
}
