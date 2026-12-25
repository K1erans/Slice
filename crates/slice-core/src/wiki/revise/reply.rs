//! The edit job's answer, and its replacements as changes that fit the page.

use crate::job::invisible;
use crate::wiki::ask::fenced;
use crate::wiki::merged::Merged;
use crate::wiki::proposal::Change;
use crate::wiki::text::marker;
pub use crate::wiki::write::reply::BODY_LIMIT;
use crate::wiki::write::reply::{self, Declaration, Declared};
use serde::Deserialize;
use serde_json::Value;

/// More than this for one page is junk.
const REPLACEMENTS: usize = 300;

#[derive(Deserialize)]
pub struct Answer {
    pub replacements: Vec<Replacement>,
    pub sources: Vec<Declaration>,
    pub reasons: Vec<Declared>,
}

#[derive(Deserialize)]
pub struct Replacement {
    old: String,
    new: String,
    /// The pull request behind it, 0 for none.
    #[serde(default)]
    pr: i64,
}

pub fn read(answer: &Value) -> Result<Answer, String> {
    reply::read(answer).ok_or_else(|| "It didn't have the shape asked for.".into())
}

/// The replacements, each of which matches `page` exactly once. `Err`: what is wrong with those that don't.
pub fn changes(
    page: &str,
    replacements: Vec<Replacement>,
    merged: &Merged,
) -> Result<Vec<Change>, String> {
    if replacements.len() > REPLACEMENTS {
        return Err("It had far too many replacements.".into());
    }
    let mut out = Vec::new();
    let mut wrong = String::new();
    for Replacement { old, new, pr } in replacements {
        // A page with Windows line ends reaches the job as it is, but the job seldom writes them back.
        let windows = with_windows_ends(&old);
        let old = match page.contains(&old) || !page.contains(&windows) {
            true => old,
            false => windows,
        };
        match count(page, &old) {
            1 => out.push(Change {
                new: added(&old, &new, page),
                old,
                pr: behind(pr, merged),
                sources: Vec::new(),
            }),
            n => {
                let times = match n {
                    0 => "doesn't stand on the page",
                    _ => "stands on the page more than once",
                };
                wrong.push_str(&format!(
                    "\n\nThis `old` text {times}:\n\n{}",
                    fenced("text", &old, 1_000)
                ));
            }
        }
        if wrong.len() > 5_000 {
            break;
        }
    }
    match wrong.is_empty() {
        true => Ok(out),
        false => Err(format!(
            "Each `old` text must match the page exactly once.{wrong}"
        )),
    }
}

/// How often `part` stands in `text`, up to 2.
fn count(text: &str, part: &str) -> usize {
    let Some(c) = part.chars().next() else {
        return 0;
    };
    let Some(at) = text.find(part) else { return 0 };
    1 + usize::from(text[at + c.len_utf8()..].contains(part))
}

/// The pull request `number`, if it merged. The only one there is, when the job didn't say.
fn behind(number: i64, merged: &Merged) -> Option<u32> {
    let named = u32::try_from(number).ok().and_then(|n| merged.pr(n));
    let only = match &merged.prs[..] {
        [one] if merged.direct.is_empty() && !merged.cut => Some(one),
        _ => None,
    };
    named.or(only).map(|pr| pr.number)
}

/// `new` without what a page can't have: signs nobody sees and footnote definitions. What `old` has of them stays. Its
/// lines end as the page's do.
fn added(old: &str, new: &str, page: &str) -> String {
    // Text that mixes line ends keeps them where the job repeats them.
    let mixed = old.contains("\r\n") && old.replace("\r\n", "").contains('\n');
    let new = match mixed {
        true => new.to_owned(),
        false => new.replace("\r\n", "\n"),
    };
    let mut code = false;
    let mut out = String::with_capacity(new.len());
    for line in new.split_inclusive('\n') {
        let start = line.trim_start();
        code ^= start.starts_with("```");
        let defines = marker(start).is_some_and(|id| start[id.len() + 3..].starts_with(':'));
        if code || !defines || old.contains(line.trim_end()) {
            out.push_str(line);
        }
    }
    let out: String = out
        .chars()
        .filter_map(|c| match c {
            '\n' | '\t' => Some(c),
            c if (c != '\r' || mixed) && old.contains(c) => Some(c),
            '\r' | '\u{2028}' | '\u{2029}' => Some('\n'),
            c => (!c.is_control() && !invisible(c)).then_some(c),
        })
        .collect();
    // `old` says which line ends are used there, and without one the page does.
    let around = if old.contains('\n') { old } else { page };
    match !mixed && around.contains("\r\n") {
        true => with_windows_ends(&out),
        false => out,
    }
}

fn with_windows_ends(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\n', "\r\n")
}
