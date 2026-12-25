//! What the jobs answered, read strictly: a reply of another shape is no answer. Numbers are only read as numbers here;
//! whether a line or a sentence exists is for the checks to say.

use crate::job::invisible;
use crate::wiki::text::marker;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

/// A page is at most this many bytes.
pub const BODY_LIMIT: usize = 200_000;

#[derive(Deserialize)]
pub struct Page {
    pub reasons: Vec<Declared>,
    pub sources: Vec<Declaration>,
    pub body: String,
    /// Sentences the job itself found no source for.
    pub unsourced: Vec<String>,
    pub gaps: Vec<String>,
}

#[derive(Deserialize)]
pub struct Declared {
    pub text: String,
    pub source: i64,
    pub quote: String,
}

#[derive(Deserialize)]
pub struct Declaration {
    pub id: i64,
    pub kind: String,
    pub path: String,
    pub start: i64,
    pub end: i64,
    #[serde(rename = "ref")]
    pub commit: String,
}

#[derive(Deserialize)]
pub struct ReasonCheck {
    pub checked: Vec<Entry>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Entry {
    /// The sentence's number, from 1.
    pub n: i64,
    pub quote: String,
    pub path: String,
    pub verdict: Verdict,
    #[serde(default)]
    pub instead: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Behaviour,
    Stated,
    NotStated,
}

/// The answer as `T`.
pub fn read<T: DeserializeOwned>(answer: &Value) -> Option<T> {
    T::deserialize(answer).ok()
}

/// The page's text without what a page can't have: its title, footnote definitions, and signs nobody sees. `None`
/// when nothing is left, or far too much.
pub fn body(written: &str) -> Option<String> {
    let text: String = written
        .replace("\r\n", "\n")
        .replace(['\r', '\u{2028}', '\u{2029}'], "\n")
        .chars()
        .filter(|c| matches!(c, '\n' | '\t') || !(c.is_control() || invisible(*c)))
        .collect();
    let mut code = false;
    let mut lines: Vec<&str> = text
        .lines()
        .filter(|line| {
            let line = line.trim_start();
            code ^= line.starts_with("```");
            let definition =
                || marker(line).is_some_and(|id| line[id.len() + 3..].starts_with(':'));
            code || !definition()
        })
        .skip_while(|line| line.trim().is_empty())
        .collect();
    if lines
        .first()
        .is_some_and(|line| line.trim_start().starts_with("# "))
    {
        lines.remove(0);
    }
    let body = lines.join("\n");
    let body = body.trim_matches('\n').trim_end();
    (!body.trim().is_empty() && body.len() <= BODY_LIMIT).then(|| format!("{body}\n"))
}
