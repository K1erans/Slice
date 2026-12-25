//! A sentence without its unstated part, as the reason check proposes it: only the sentence's own words count.

use crate::wiki::text::{cells, plain, starts_block};

/// `instead` as it may stand in place of `sentence`, with the sentence's markers. `None` unless it is `sentence` with
/// words left out: nothing added, changed, moved or turned into its opposite.
pub fn accept(sentence: &str, instead: &str, row: bool) -> Option<String> {
    let old = plain(sentence);
    let new = plain(instead);
    // A job may repeat the list sign, which isn't part of the sentence.
    let new = match new.strip_prefix("- ") {
        Some(rest) if !row => rest.trim(),
        _ => new.as_str(),
    };
    let one_line = !new.contains(['\n', '\r']) && new.matches('`').count() % 2 == 0;
    let shape = match row {
        true => new.starts_with('|') && new.ends_with('|') && cells(new) == cells(&old),
        false => !starts_block(new),
    };
    if !one_line || !shape || !leaves_words_out(&old, new) {
        return None;
    }
    let mut out = new.to_owned();
    // A line that introduces something still does.
    if !row && old.ends_with(':') {
        out.truncate(out.trim_end_matches(['.', ':', ',']).len());
        out.push(':');
    } else if !row && !out.ends_with(['.', '!', '?', ':', '"', '”', ')']) {
        out.push('.');
    }
    Some(out)
}

/// Words that turn a sentence around or say when it holds. One of them may only go with its whole clause, from a sign or
/// a [`REASON`] to a sign or the end. A clause that opens with a sign must not have one of them, or "do", as its first
/// word, nor one as the last before a sign: "do not, ever, delete it", "do not stop, restart or delete it".
const TURNS: [&str; 22] = [
    "not", "no", "never", "none", "nothing", "without", "cannot", "only", "unless", "except",
    "neither", "nor", "hardly", "rarely", "barely", "seldom", "fails", "if", "when", "until",
    "but", "while",
];
/// Words that open a reason, whose clause may go without a comma before it.
const REASON: [&str; 3] = ["because", "since", "so"];

/// Whether `new` is `old` with words left out, and none of them turned what stays around.
fn leaves_words_out(old: &str, new: &str) -> bool {
    let (old, new) = (words(old), words(new));
    if new.len() < 2 || new.len() >= old.len() {
        return false;
    }
    let turns = |word: &Word| {
        let word = word.text.to_lowercase();
        TURNS.contains(&word.as_str()) || word.ends_with("n't") || word.ends_with("n’t")
    };
    let mut kept = new.iter().enumerate().peekable();
    // The words left out since the last one that stayed, and whether any went before those.
    let mut out: Vec<&Word> = Vec::new();
    let mut cut_before = false;
    for word in old.iter().map(Some).chain([None]) {
        let stays = match (word, kept.peek()) {
            // The new first word may have got its capital.
            (Some(word), Some((0, want))) => word.text.to_lowercase() == want.text.to_lowercase(),
            (Some(word), Some((_, want))) => word.text == want.text,
            (None, want) => want.is_none(),
            (Some(_), None) => false,
        };
        if !stays {
            let Some(word) = word else { return false };
            out.push(word);
            continue;
        }
        // "It does not retry" must not become "It does retry", nor "It retries, unless told not to" "It retries".
        if out.iter().any(|word| turns(word)) {
            let reason = REASON.contains(&out[0].text.to_lowercase().as_str());
            let whole = out[0].after_sign || reason;
            let ends = word.is_none_or(|next| next.after_sign);
            let own_clause = |word: &&Word| {
                word.after_sign && (turns(word) || word.text.eq_ignore_ascii_case("do"))
            };
            // "Because it often fails, and" may go: there the last word only ends the reason.
            let last = out.last().filter(|_| !reason).copied().zip(word);
            let reaches_on = out
                .windows(2)
                .map(|pair| (pair[0], pair[1]))
                .chain(last)
                .any(|(w, next)| turns(w) && next.after_sign);
            let forbids = out.iter().any(own_clause) || reaches_on;
            if cut_before || !whole || !ends || forbids {
                return false;
            }
        }
        cut_before |= !out.is_empty();
        out.clear();
        kept.next();
    }
    kept.peek().is_none()
}

struct Word<'a> {
    text: &'a str,
    /// A comma, a bracket, a dash or another sign that parts clauses stands before it.
    after_sign: bool,
}

/// Words with the signs inside them (`--dry-run`, `a::b`), but not the punctuation around them.
fn words(text: &str) -> Vec<Word<'_>> {
    const SIGNS: [char; 8] = [',', ';', ':', '(', ')', '—', '–', '|'];
    let mut out = Vec::new();
    let mut after_sign = false;
    for written in text.split_whitespace() {
        let text = written.trim_matches(|c| {
            SIGNS.contains(&c) || matches!(c, '.' | '!' | '?' | '"' | '“' | '”' | '*' | '_')
        });
        let Some(at) = written.find(text).filter(|_| !text.is_empty()) else {
            after_sign |= written.contains(SIGNS);
            continue;
        };
        after_sign |= written[..at].contains(SIGNS);
        out.push(Word { text, after_sign });
        after_sign = written[at + text.len()..].contains(SIGNS);
    }
    out
}
