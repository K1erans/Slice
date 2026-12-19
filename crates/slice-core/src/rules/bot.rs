//! A review bot's score (AM-11). Judges: Waiting or Blocked.
//!
//! The bot's posts and its template from the review settings are both cleaned ([`clean`]), then the template is
//! matched with a small hand-written matcher ([`find`]): no regular expressions, and linear in the post's length for
//! a given template.

use super::condition::{BotScore, Check, Id};
use super::settings::{ReviewSettings, SETTINGS_PATH};
use super::snapshot::Snapshot;
use super::verdict::Reason;
use super::words::same_login;
use std::cmp::Reverse;

/// The placeholder for the score in a template.
const N: &str = "{n}";

/// Stands in for `{n}` while a template is cleaned: a private-use character no template can contain.
const SLOT: char = '\u{E000}';

/// The newest current post by `score.from` that [`find`] reads a score from with the bot's template in `settings`,
/// at or above `score.at_least`. No template for the bot: Blocked, with the login as evidence.
///
/// Current posts: review bodies on the head, check run titles and summaries and commit status descriptions on the
/// head, and issue comments last edited after `head_since`. Newest first across all of them, by the time GitHub set:
/// a review's `submitted_at`, a check's or status's `updated_at`, a comment's `updated_at`. On a tie, reviews before
/// checks and statuses before comments, then the later in its list first, a check run's title before its summary.
/// Posts with no score are skipped. None: Waiting, "<bot> hasn't scored the latest push
/// yet". Under the minimum: Blocked, with the score as evidence. A check run counts only when the caller knows
/// its poster.
pub(super) fn check(score: &BotScore, snap: &Snapshot, settings: &ReviewSettings) -> Check {
    let bot = score.from.trim();
    let Some(template) = settings.template(bot) else {
        return Check::Unmet(Reason::blocked(
            Id::BotScore,
            bot,
            format!("No template for {bot} in {SETTINGS_PATH}"),
        ));
    };
    let found = posts(bot, snap)
        .into_iter()
        .find_map(|post| find(&clean(post), template));
    let min = score.at_least.0;
    match found {
        None => Check::Unmet(Reason::waiting(
            Id::BotScore,
            bot,
            format!("{bot} hasn't scored the latest push yet"),
        )),
        Some(n) if n >= min => Check::Holds(format!("{bot} scored {n}, at least {min}")),
        Some(n) => Check::Unmet(Reason::blocked(
            Id::BotScore,
            n.to_string(),
            format!("{bot} scored {n}, needs {min}"),
        )),
    }
}

/// Whether `find` is a usable template: text with exactly one `{n}` where the score goes. The settings parser calls
/// it.
pub(super) fn validate(find: &str) -> Result<(), String> {
    if find.matches(N).count() == 1 {
        Ok(())
    } else {
        Err("the template needs exactly one {n}".into())
    }
}

/// `text` as templates see it: markdown emphasis (`*`, `_`), code backticks, link brackets and heading `#`s
/// removed, a link `[text](url)` reduced to its text, every run of whitespace a single space, lowercase.
pub fn clean(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut space = false;
    for line in text.lines() {
        let line: Vec<char> = without_heading(line.trim_start()).chars().collect();
        let mut close = CloseParen::default();
        let mut i = 0;
        while i < line.len() {
            if line[i] == ']'
                && line.get(i + 1) == Some(&'(')
                && let Some(end) = close.after(&line, i + 2)
            {
                i = end + 1;
                continue;
            }
            match line[i] {
                '*' | '_' | '`' | '[' | ']' => {}
                c if c.is_whitespace() => space = true,
                c => {
                    if space && !out.is_empty() {
                        out.push(' ');
                    }
                    space = false;
                    out.extend(c.to_lowercase());
                }
            }
            i += 1;
        }
        space = true;
    }
    out
}

/// The score in the first match of `template` in `cleaned_text` (already passed through [`clean`]). The template
/// is cleaned here. `{n}` matches a whole number or a decimal with a digit before its point (`4`, `4.5`, not `.5`),
/// not starting right after a digit and read as far as it goes. Spacing doesn't matter: the text may have a space
/// between any two parts of the template, with or without one in the template, so `{n}/5` reads "4 / 5". None when
/// nothing matches or the template has no single `{n}`.
pub fn find(cleaned_text: &str, template: &str) -> Option<f64> {
    validate(template).ok()?;
    let tokens: Vec<Token> = clean(&template.replace(SLOT, "").replace(N, &SLOT.to_string()))
        .chars()
        .filter(|&c| c != ' ')
        .map(|c| match c {
            SLOT => Token::Number,
            c => Token::Char(c),
        })
        .collect();
    let text: Vec<char> = cleaned_text.chars().collect();
    (0..text.len()).find_map(|start| match_at(&text, start, &tokens))
}

/// One piece of a cleaned template.
enum Token {
    Char(char),
    Number,
}

/// The number when `tokens` match `text` from `start`. A space in the text may come before any token but the
/// first; cleaned text has at most one in a row, so skipping it when present never needs backtracking.
fn match_at(text: &[char], start: usize, tokens: &[Token]) -> Option<f64> {
    let mut i = start;
    let mut number = None;
    for token in tokens {
        if i > start && text.get(i) == Some(&' ') {
            i += 1;
        }
        match token {
            Token::Char(c) => {
                if text.get(i) != Some(c) {
                    return None;
                }
                i += 1;
            }
            Token::Number => {
                if i > 0 && text[i - 1].is_ascii_digit() {
                    return None;
                }
                let end = number_end(text, i)?;
                number = text[i..end]
                    .iter()
                    .collect::<String>()
                    .parse::<f64>()
                    .ok()
                    .filter(|n| n.is_finite());
                i = end;
            }
        }
    }
    number
}

/// Where the number starting at `i` ends: digits, then a point and digits if there are any.
fn number_end(text: &[char], i: usize) -> Option<usize> {
    let digits_end = |from: usize| {
        (from..text.len())
            .find(|&k| !text[k].is_ascii_digit())
            .unwrap_or(text.len())
    };
    let end = digits_end(i);
    if end == i {
        return None;
    }
    let decimal =
        text.get(end) == Some(&'.') && text.get(end + 1).is_some_and(char::is_ascii_digit);
    Some(if decimal { digits_end(end + 1) } else { end })
}

/// The next `)` on a line, remembered so a line full of `](` with no `)` is still read once.
#[derive(Default)]
struct CloseParen {
    /// The last search's answer: Some(None) when there is no `)` from there on.
    last: Option<Option<usize>>,
}

impl CloseParen {
    fn after(&mut self, line: &[char], from: usize) -> Option<usize> {
        match self.last {
            Some(None) => return None,
            Some(Some(at)) if at >= from => return Some(at),
            _ => {}
        }
        let at = (from..line.len()).find(|&k| line[k] == ')');
        self.last = Some(at);
        at
    }
}

/// `line` without a leading markdown heading marker (`## `).
fn without_heading(line: &str) -> &str {
    let rest = line.trim_start_matches('#');
    if rest.len() < line.len() && (rest.is_empty() || rest.starts_with(char::is_whitespace)) {
        rest
    } else {
        line
    }
}

/// A post's place: its time newest first, then the documented tie order (source, place in its list, part).
type Rank = (Reverse<i64>, u8, Reverse<usize>, u8);

/// Every current post by `bot`, newest first, as [`check`] orders them.
fn posts<'a>(bot: &str, snap: &'a Snapshot) -> Vec<&'a str> {
    let mut found: Vec<(Rank, &'a str)> = Vec::new();
    for (at, r) in snap.reviews.iter().enumerate() {
        if same_login(&r.author, bot) && snap.is_head(&r.commit) {
            found.push(((Reverse(r.submitted_at), 0, Reverse(at), 0), &r.body));
        }
    }
    for (at, c) in snap.checks.iter().enumerate() {
        if snap.is_head(&c.commit) && c.poster.as_ref().is_some_and(|p| same_login(&p.login, bot)) {
            let key = |part| (Reverse(c.updated_at), 1, Reverse(at), part);
            found.push((key(0), &c.description));
            found.push((key(1), &c.summary));
        }
    }
    if let Some(since) = snap.head_since {
        for (at, c) in snap.comments.iter().enumerate() {
            if same_login(&c.author, bot) && c.updated_at > since {
                found.push(((Reverse(c.updated_at), 2, Reverse(at), 0), &c.body));
            }
        }
    }
    found.sort_by_key(|(key, _)| *key);
    found.into_iter().map(|(_, post)| post).collect()
}

#[cfg(test)]
mod tests;
