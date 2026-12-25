//! What people turned down on a page. The same change isn't offered again while the code it rested on reads the same.

use super::compare;
use crate::wiki::proposal::{Change, Rejected, Rejection};
use crate::wiki::text::{UnitKind, units};
use crate::wiki::write::sources::{Cited, Repository};
use crate::wiki::{Lines, Source};
use std::collections::HashSet;
use std::ops::Range;

/// The rejections that still hold.
pub struct Refused<'a> {
    repository: &'a Repository,
    saved: &'a str,
    holding: Vec<Held<'a>>,
}

struct Held<'a> {
    change: &'a Change,
    cited: &'a [Source],
    /// The lines among them, under their files' names now.
    code: Vec<Lines>,
    /// The text it would replace, when the page still has it.
    at: Option<Range<usize>>,
}

/// What a change rests on.
#[derive(Default)]
pub struct Rests<'a> {
    pub on: Vec<&'a Cited>,
    /// Lines that aren't there any more.
    pub gone: Vec<&'a Lines>,
}

impl<'a> Refused<'a> {
    pub fn new(rejected: &'a [Rejection], saved: &'a str, repository: &'a Repository) -> Self {
        let holding = rejected
            .iter()
            .filter(|r| repository.still_reads(&r.cited))
            .filter_map(|r| match &r.what {
                Rejected::Change(change) => Some(Held {
                    change,
                    cited: &r.cited,
                    code: r
                        .cited
                        .iter()
                        .filter_map(Source::lines)
                        .map(|lines| repository.followed(lines))
                        .collect(),
                    at: compare::made(saved, std::slice::from_ref(change))
                        .and_then(|made| made.into_iter().next())
                        .map(|(hunk, _)| hunk.old),
                }),
                Rejected::Archive => None,
            })
            .collect();
        Refused {
            repository,
            saved,
            holding,
        }
    }

    /// Whether a change of the page's `old` text to `new` was turned down: one that replaced some of the same text, `at`
    /// in the saved page, and rested on all the code that this one `rests` on.
    pub fn has(&self, at: &Range<usize>, old: &str, new: &str, rests: &Rests) -> bool {
        self.holding.iter().any(|held| {
            let same_text = held.at.as_ref().map_or_else(
                || share(&lost(old, new), &lost(&held.change.old, &held.change.new)),
                |was| self.meet(at, was),
            );
            let again = share(&lost(new, old), &lost(&held.change.new, &held.change.old));
            let gone_since = |gone: &&Lines| {
                let mut known = held.cited.iter().filter_map(Source::lines);
                !known.any(|lines| (&lines.path, &lines.hash) == (&gone.path, &gone.hash))
            };
            (same_text || again)
                && !rests.on.iter().any(|source| self.is_other(source, held))
                && !rests.gone.iter().any(gone_since)
        })
    }

    /// Whether they have text in common, or put something in at the same place.
    fn meet(&self, a: &Range<usize>, b: &Range<usize>) -> bool {
        if a.is_empty() && b.is_empty() {
            let between = a.start.min(b.start)..a.start.max(b.start);
            return self.saved[between].trim().is_empty();
        }
        a.start < b.end && b.start < a.end
    }

    /// Whether `source` is code that `held` didn't cite. A pull request only counts when no code was cited.
    fn is_other(&self, source: &Cited, held: &Held) -> bool {
        let Held { cited, code, .. } = held;
        match source {
            Cited::Lines { path, start, end } => !code.iter().any(|lines| {
                let meets = || {
                    let places = self.repository.places(lines);
                    places
                        .iter()
                        .any(|at| at.start() <= end && start <= at.end())
                };
                lines.path == *path && meets()
            }),
            _ if !code.is_empty() => false,
            Cited::PullRequest { number } => {
                !cited.contains(&Source::PullRequest { number: *number })
            }
            Cited::Commit { id } => !cited.contains(&Source::Commit { id: id.clone() }),
            Cited::Note(note) => !cited.contains(&Source::Note(note.clone())),
        }
    }
}

/// The sentences, headings and code lines of `old` that `new` doesn't have.
fn lost<'t>(old: &'t str, new: &str) -> HashSet<&'t str> {
    let now = texts(new);
    texts(old)
        .into_iter()
        .filter(|text| !now.contains(text))
        .collect()
}

fn texts(text: &str) -> HashSet<&str> {
    let units = units(text).into_iter();
    let words = units.filter(|(kind, _)| *kind != UnitKind::Layout);
    words.map(|(_, unit)| &text[unit]).collect()
}

fn share(a: &HashSet<&str>, b: &HashSet<&str>) -> bool {
    !a.is_disjoint(b)
}
