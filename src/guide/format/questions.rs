//! Which questions a guide asks: none on a decision the reviewer stated, none
//! twice, and a "why X rather than Y" is a trade-off. Ported from
//! guide-whiteboard.ts.

use std::collections::BTreeSet;

use crate::guide::{QuizQuestion, WrittenPrompt};

/// A question with the index of the whiteboard decision it tests. The index
/// only matters during validation, so the guide model does not keep it.
pub(super) struct Tagged<T> {
    pub item: T,
    pub decision: Option<usize>,
}

pub(super) trait Question {
    fn question(&self) -> &str;
}

impl Question for QuizQuestion {
    fn question(&self) -> &str {
        &self.question
    }
}

impl Question for WrittenPrompt {
    fn question(&self) -> &str {
        &self.question
    }
}

/// A question already put to the reviewer.
pub(super) struct Asked {
    words: BTreeSet<String>,
    decision: Option<usize>,
}

impl<T: Question> From<&Tagged<T>> for Asked {
    fn from(q: &Tagged<T>) -> Self {
        Asked {
            words: content_words(q.item.question()),
            decision: q.decision,
        }
    }
}

pub(super) fn untag<T>(questions: Vec<Tagged<T>>) -> Vec<T> {
    questions.into_iter().map(|q| q.item).collect()
}

pub(super) fn without_stated<T>(
    questions: Vec<Tagged<T>>,
    stated: &BTreeSet<usize>,
) -> Vec<Tagged<T>> {
    questions
        .into_iter()
        .filter(|q| q.decision.is_none_or(|d| !stated.contains(&d)))
        .collect()
}

/// Drops the questions that repeat one in `asked` or earlier in the list, and
/// adds the rest to `asked`.
pub(super) fn without_repeats<T: Question>(
    questions: Vec<Tagged<T>>,
    asked: &mut Vec<Asked>,
) -> Vec<Tagged<T>> {
    questions
        .into_iter()
        .filter(|q| {
            let this = Asked::from(q);
            let repeat = asked.iter().any(|a| {
                let same_decision = a.decision.is_some() && a.decision == this.decision;
                same_question(&a.words, &this.words, same_decision)
            });
            if !repeat {
                asked.push(this);
            }
            !repeat
        })
        .collect()
}

/// Most content words shared, or a good part of them when both questions
/// test the same decision.
fn same_question(a: &BTreeSet<String>, b: &BTreeSet<String>, same_decision: bool) -> bool {
    if a.is_empty() || b.is_empty() {
        return false;
    }
    let shared = a.intersection(b).count() as f64;
    shared / a.len().min(b.len()) as f64 >= if same_decision { 0.6 } else { 0.65 }
}

const FILLER: &[&str] = &[
    "why", "what", "when", "where", "which", "how", "does", "did", "do", "the", "a", "an", "and",
    "or", "of", "to", "in", "on", "for", "is", "are", "was", "be", "it", "its", "this", "that",
    "than", "rather", "instead", "not", "over", "from", "with", "by", "as", "at", "into", "each",
    "every", "all", "any", "first",
];

/// The content words of a question, roughly stemmed ("matching runs" → "match run").
fn content_words(text: &str) -> BTreeSet<String> {
    let lower = text.to_lowercase().replace('`', "");
    lower
        .split(|c: char| !is_word(c))
        .filter(|w| w.len() > 2 && !FILLER.contains(w))
        .map(|w| {
            let stem = ["ing", "ed", "es", "s"]
                .iter()
                .find_map(|suffix| w.strip_suffix(suffix))
                .unwrap_or(w);
            stem.to_string()
        })
        .collect()
}

fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// "Why … rather than / instead of / over / not …".
pub(super) fn asks_tradeoff(question: &str) -> bool {
    let lower = question.trim_start().to_ascii_lowercase();
    let Some(rest) = lower.strip_prefix("why") else {
        return false;
    };
    if rest.starts_with(is_word) {
        return false;
    }
    ["rather than", "instead of", "over", "not"]
        .iter()
        .any(|phrase| {
            rest.match_indices(phrase).any(|(i, _)| {
                let before = rest[..i].chars().next_back().is_none_or(|c| !is_word(c));
                let after = rest[i + phrase.len()..]
                    .chars()
                    .next()
                    .is_none_or(|c| !is_word(c));
                before && after
            })
        })
}
