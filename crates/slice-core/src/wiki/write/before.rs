//! What stood on a page before a job's text went into it. The checks correct and remove only the rest: a person may
//! have written what was there. Before a new page there was nothing.

use crate::wiki::text::{Kind, UnitKind, parts, units};
use std::collections::HashMap;
use std::ops::Range;

/// The sentences, headings and code lines of a text, each with how often it stands there.
#[derive(Default)]
pub struct Before(HashMap<(UnitKind, String), usize>);

impl Before {
    pub fn of(body: &str) -> Before {
        Before::outside(body, &[])
    }

    /// Without those that lie in one of `ranges`, or that one of them goes on from.
    pub fn outside(body: &str, ranges: &[Range<usize>]) -> Before {
        let mut out = Before::default();
        for (kind, unit) in units(body) {
            let touched = ranges
                .iter()
                .any(|r| r.start == unit.end || r.start < unit.end && unit.start < r.end);
            if kind != UnitKind::Layout && !touched {
                *out.0.entry((kind, body[unit].to_owned())).or_default() += 1;
            }
        }
        out
    }

    pub fn had(&self, kind: UnitKind, text: &str) -> bool {
        !self.0.is_empty() && self.0.contains_key(&(kind, text.to_owned()))
    }

    /// For each sentence of `body`: it wasn't there before, so the checks may change it.
    pub fn new_sentences(&self, body: &str) -> Vec<bool> {
        units(body)
            .into_iter()
            .filter(|(kind, _)| *kind == UnitKind::Sentence)
            .map(|(kind, unit)| !self.had(kind, &body[unit]))
            .collect()
    }

    /// `body` with `change` applied to everything new in it but its code blocks.
    pub fn correct(&self, body: &str, mut change: impl FnMut(&str) -> String) -> String {
        let mut out = String::with_capacity(body.len());
        for part in parts(body) {
            let whole = &body[part.span.clone()];
            if part.kind == Kind::Code || self.had(UnitKind::Heading, whole.trim_end()) {
                out.push_str(whole);
                continue;
            }
            let mut from = part.span.start;
            for sentence in part.sentences {
                if self.had(UnitKind::Sentence, &body[sentence.clone()]) {
                    out.push_str(&change(&body[from..sentence.start]));
                    out.push_str(&body[sentence.clone()]);
                    from = sentence.end;
                }
            }
            out.push_str(&change(&body[from..part.span.end]));
        }
        out
    }

    /// Whether everything here is in `body`, as often.
    pub fn is_in(&self, body: &str) -> bool {
        let now = Before::of(body).0;
        self.0
            .iter()
            .all(|(unit, count)| now.get(unit).is_some_and(|n| n >= count))
    }

    /// Whether what of it stands in `was` still does in `now`.
    pub fn stays(&self, was: &str, now: &str) -> bool {
        let mut both = Before::of(was);
        both.0.retain(|unit, count| {
            *count = (*count).min(self.0.get(unit).copied().unwrap_or(0));
            *count > 0
        });
        both.is_in(now)
    }
}
