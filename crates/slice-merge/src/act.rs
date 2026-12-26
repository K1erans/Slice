//! AM-23, AM-25 and AM-26's writes: the `Slice merge` check run, merges with the head pinned, the comment saying why
//! the App merged, and branch updates.
//!
//! [`output`] is pure: a verdict in, the check run's status, title and summary out. Its reason lines are the same
//! [`slice_core::rules::Reason::text`] Slice's queue shows.

use crate::github::{Auth, Error, Github, Reply, Token, status_error};
use crate::read::{CHECK_NAME, OwnCheck, RULES_PATH};
use crate::state::Pauser;
use serde_json::json;
use slice_core::rules::app_report::{self, AppReport};
use slice_core::rules::{
    Decision, Id, JevResult, JevState, Method, Mode, Outcome, SETTINGS_PATH, Verdict,
};

/// A check run's state on GitHub.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    /// Not finished: a yellow dot.
    InProgress,
    /// Finished with a conclusion.
    Completed(Conclusion),
}

/// A finished check run's conclusion.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Conclusion {
    /// Green.
    Success,
    /// Grey; counts as passing.
    Neutral,
    /// Red.
    Failure,
}

/// What the check run says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckOutput {
    /// Its state.
    pub status: Status,
    /// One line, shown next to the check's name.
    pub title: String,
    /// Markdown: the verdict, the rule, every reason.
    pub summary: String,
    /// The App's report for Slice ([`app_report::write`]): GitHub shows nothing of it.
    pub text: String,
}

/// Everything the check run reports for one pull request at its head.
#[derive(Clone, Copy, Debug)]
pub struct Situation<'a> {
    /// The rules' decision.
    pub decision: &'a Decision,
    /// The repository has no rules file.
    pub missing_rules: bool,
    /// Who paused the App for this repository, if anyone.
    pub paused: Option<&'a Pauser>,
    /// GitHub's message when it refused to merge this head.
    pub refused: Option<&'a str>,
    /// What the App tells Slice about this head, written into the check run's text. `None`: no text.
    pub report: Option<&'a AppReport>,
}

/// The check run for `s`. The headline, most pressing first: no rules file, paused, refused, then the verdict. A pause
/// or a refusal keeps the verdict below it.
pub fn output(s: &Situation) -> CheckOutput {
    let headline = headline(s);
    // A pause or refusal comes before the verdict, inside the same limit.
    let below = |preamble: String| {
        let room = MAX_SUMMARY.saturating_sub(preamble.len());
        format!("{preamble}{}", verdict_text(s.decision, room))
    };
    let (title, summary) = match headline {
        Headline::NoRulesFile => (
            "No rules file".to_string(),
            format!(
                "This repository has no `{RULES_PATH}` on its default branch, so the App merges nothing here until \
                 one is added there."
            ),
        ),
        Headline::Paused(p) => (
            if p.keep_updating_branches {
                format!("Paused by {}, still updating branches", p.by)
            } else {
                format!("Paused by {}", p.by)
            },
            below(format!(
                "**Paused** by {} since {}. The App merges nothing here until it's resumed; the verdict below \
                 applies once it is.{}\n\n",
                clip(&p.by, LONGEST_FIELD),
                utc(p.at),
                if p.keep_updating_branches {
                    " Branches are still brought up to date."
                } else {
                    ""
                },
            )),
        ),
        Headline::Refused(message) => (
            "GitHub refused the merge".to_string(),
            below(format!(
                "**GitHub refused the merge**: {}\n\nThe App tries again in 10 minutes, or as soon as the pull \
                 request or its base branch changes.\n\n",
                clip(message, LONGEST_FIELD),
            )),
        ),
        Headline::NoRule => (
            "No merge rule applies".to_string(),
            verdict_text(s.decision, MAX_SUMMARY),
        ),
        Headline::Verdict(outcome) => (
            verdict_title(outcome),
            verdict_text(s.decision, MAX_SUMMARY),
        ),
    };
    CheckOutput {
        status: conclusion(&headline),
        title: clip(&one_line(&title), MAX_TITLE),
        summary,
        text: s.report.map(report_text).unwrap_or_default(),
    }
}

/// `report` as the check run's text: each Scored list cut to its lowest and its highest chunk (all a verdict ever
/// uses: `at_least` judges the lowest, `at_most` the highest; a score that isn't a number counts as both), and as many
/// statements as fit GitHub's limit on the text. A statement left out reads in Slice as not checked yet, the safe
/// side.
fn report_text(report: &AppReport) -> String {
    let jev: Vec<JevResult> = report.jev.iter().map(lowest_and_highest).collect();
    let mut kept = AppReport {
        head: report.head.clone(),
        head_seen: report.head_seen,
        jev,
    };
    loop {
        let text = app_report::write(&kept);
        if text.chars().count() <= MAX_TEXT || kept.jev.pop().is_none() {
            return text;
        }
    }
}

/// `result` with a Scored list cut to its lowest and its highest chunk, in list order, once when they are the same.
/// Of equal scores, the first, as `jev::check` reports; a score that isn't a number is both the lowest and the
/// highest, so the first one is all that's kept.
fn lowest_and_highest(result: &JevResult) -> JevResult {
    let state = match &result.state {
        JevState::Scored(scores) => {
            let first_by = |key: fn(f64) -> f64| {
                (0..scores.len())
                    .min_by(|&a, &b| key(scores[a].score).total_cmp(&key(scores[b].score)))
            };
            let lowest = first_by(|s| if s.is_nan() { f64::NEG_INFINITY } else { s });
            let highest = first_by(|s| if s.is_nan() { f64::NEG_INFINITY } else { -s });
            let mut kept: Vec<usize> = lowest.into_iter().chain(highest).collect();
            kept.sort_unstable();
            kept.dedup();
            JevState::Scored(kept.into_iter().map(|i| scores[i].clone()).collect())
        }
        other => other.clone(),
    };
    JevResult {
        statement: result.statement.clone(),
        state,
    }
}

/// What the check run leads with.
enum Headline<'a> {
    NoRulesFile,
    Paused(&'a Pauser),
    Refused(&'a str),
    NoRule,
    /// A shared verdict; `rule: None` is a broken rules file.
    Verdict(&'a Outcome),
}

fn headline<'a>(s: &Situation<'a>) -> Headline<'a> {
    if s.missing_rules {
        Headline::NoRulesFile
    } else if let Some(p) = s.paused {
        Headline::Paused(p)
    } else if let Some(m) = s.refused {
        Headline::Refused(m)
    } else if let Some(o) = &s.decision.shared {
        Headline::Verdict(o)
    } else {
        Headline::NoRule
    }
}

/// The check run's colour for each headline (Q1): never red for waiting on a person; red only for a broken rules or
/// review settings file, which stops every merge.
fn conclusion(h: &Headline) -> Status {
    use Conclusion::*;
    match h {
        Headline::Verdict(Outcome { rule: None, .. }) => Status::Completed(Failure),
        Headline::Verdict(o) => match o.verdict {
            Verdict::Ready => Status::Completed(Success),
            Verdict::Waiting(_) => Status::InProgress,
            Verdict::Blocked(_) => Status::Completed(Neutral),
        },
        Headline::NoRule | Headline::NoRulesFile | Headline::Paused(_) | Headline::Refused(_) => {
            Status::Completed(Neutral)
        }
    }
}

/// GitHub's limits: a title we keep to one short line, and a summary of at most 65,535 characters.
const MAX_TITLE: usize = 100;
const MAX_SUMMARY: usize = 65_535;
/// GitHub's limit on a check run's text, in characters.
const MAX_TEXT: usize = 65_535;
/// GitHub's limit on a comment's body, in characters; counted here in bytes, which is never fewer.
const MAX_COMMENT: usize = 65_536;
/// Room kept for the "left out" line.
const FOOTER_ROOM: usize = 100;
/// The most of a pauser's name or GitHub's message the summary repeats.
const LONGEST_FIELD: usize = 1_000;

fn verdict_title(o: &Outcome) -> String {
    let first = o.verdict.reasons().first().map_or("", |r| r.text.as_str());
    match (&o.verdict, &o.rule) {
        (Verdict::Ready, Some(rule)) if rule.mode == Mode::Automatic => {
            format!("Ready: merging with rule {}", rule.name)
        }
        (Verdict::Ready, Some(rule)) => format!("Ready: merge it in Slice (rule {})", rule.name),
        (Verdict::Ready, None) => "Ready".to_string(),
        (Verdict::Waiting(_), _) => format!("Waiting: {first}"),
        (Verdict::Blocked(_), _) => format!("Blocked: {first}"),
    }
}

/// The verdict and its rule, then every reason as Slice's queue shows it; or, with no verdict, each rule and why it
/// doesn't apply. At most `room` bytes.
fn verdict_text(d: &Decision, room: usize) -> String {
    let Some(o) = &d.shared else {
        if d.skipped.is_empty() {
            return "No merge rule applies: the rules file has no rules.".to_string();
        }
        let lines: Vec<String> = d
            .skipped
            .iter()
            .map(|s| format!("{}: {}", s.rule, s.text))
            .collect();
        return with_lines(
            "No merge rule applies to this pull request, so the App leaves it alone:".to_string(),
            &lines,
            "rules",
            room,
        );
    };
    let word = match o.verdict {
        Verdict::Ready => "Ready",
        Verdict::Waiting(_) => "Waiting",
        Verdict::Blocked(_) => "Blocked",
    };
    let head = match &o.rule {
        None => format!(
            "**{word}**: {} can't be used, so the App merges nothing in this repository.",
            broken_files(o)
        ),
        Some(rule) if rule.mode == Mode::Automatic => format!(
            "**{word}** under rule **{}**, which merges automatically ({}).",
            clip(&rule.name, LONGEST_FIELD),
            method_name(rule.merge_method)
        ),
        Some(rule) => format!(
            "**{word}** under rule **{}**, which is Ask me: someone merges it in Slice.",
            clip(&rule.name, LONGEST_FIELD)
        ),
    };
    // Each line once: a required check the rule also names comes back from the floor and from the rule, as in
    // Slice's queue.
    let mut lines: Vec<String> = Vec::new();
    for reason in o.verdict.reasons() {
        if !lines.contains(&reason.text) {
            lines.push(reason.text.clone());
        }
    }
    with_lines(head, &lines, "reasons", room)
}

/// Which files a verdict without a rule blames, by path: the rules file, the review settings file, or both.
fn broken_files(o: &Outcome) -> String {
    let blames = |id: Id| o.verdict.reasons().iter().any(|r| r.id == id);
    let rules = format!("the rules file `{RULES_PATH}`");
    let settings = format!("the review settings file `{SETTINGS_PATH}`");
    match (blames(Id::RulesFile), blames(Id::SettingsFile)) {
        (true, true) => format!("{rules} and {settings}"),
        (false, true) => settings,
        _ => rules,
    }
}

/// `head`, then one `- ` line per item, cut to fit `room` bytes with a last line counting the `noun` left out.
/// Items hold pull request content (paths, logins, labels), so each control character or line break in one becomes a
/// space: an item can't start a line of its own.
fn with_lines(head: String, items: &[String], noun: &str, room: usize) -> String {
    let mut out = head;
    if items.is_empty() {
        return out;
    }
    let items: Vec<String> = items
        .iter()
        .map(|item| {
            item.chars()
                .map(|c| match c {
                    '\u{2028}' | '\u{2029}' => ' ',
                    c if c.is_control() => ' ',
                    c => c,
                })
                .collect()
        })
        .collect();
    out.push('\n');
    let total: usize = out.len() + items.iter().map(|i| i.len() + 3).sum::<usize>();
    let budget = if total <= room {
        room
    } else {
        room.saturating_sub(FOOTER_ROOM)
    };
    for (shown, item) in items.iter().enumerate() {
        if out.len() + item.len() + 3 > budget {
            let left = items.len() - shown;
            out.push_str(&format!(
                "\n- …and {left} more {noun} left out: GitHub limits a check run's summary"
            ));
            return out;
        }
        out.push_str("\n- ");
        out.push_str(item);
    }
    out
}

/// `text` with every run of whitespace, line breaks included, as one space.
fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// At most `max` characters of `text`, ending in `…` when cut. Cuts between words when that keeps at least half the
/// room, so prose isn't cut mid-word while a single huge branch name or path still shows its start.
fn clip(text: &str, max: usize) -> String {
    if max == 0 {
        return String::new();
    }
    let mut chars = text.char_indices();
    let Some((cut, next)) = chars.nth(max - 1) else {
        return text.to_string();
    };
    if chars.next().is_none() {
        return text.to_string();
    }
    let prefix = &text[..cut];
    let body = if next.is_whitespace() || prefix.ends_with(char::is_whitespace) {
        prefix.trim_end()
    } else if let Some(space) = prefix.rfind(char::is_whitespace) {
        let whole = prefix[..space].trim_end();
        if whole.chars().count() >= max / 2 {
            whole
        } else {
            prefix.trim_end()
        }
    } else {
        prefix.trim_end()
    };
    format!("{body}…")
}

/// Unix seconds as `YYYY-MM-DD HH:MM UTC` (proleptic Gregorian; Howard Hinnant's days-to-civil).
fn utc(at: i64) -> String {
    let days = at.div_euclid(86_400);
    let secs = at.rem_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02} UTC",
        secs / 3_600,
        secs % 3_600 / 60
    )
}

/// The merge method as GitHub's API and the decision log spell it.
pub(crate) fn method_name(m: Method) -> &'static str {
    match m {
        Method::Squash => "squash",
        Method::Merge => "merge",
        Method::Rebase => "rebase",
    }
}

/// GitHub's `status` and `conclusion` for a check run.
fn wire(status: Status) -> (&'static str, Option<&'static str>) {
    match status {
        Status::InProgress => ("in_progress", None),
        Status::Completed(c) => (
            "completed",
            Some(match c {
                Conclusion::Success => "success",
                Conclusion::Neutral => "neutral",
                Conclusion::Failure => "failure",
            }),
        ),
    }
}

/// Creates the `Slice merge` check run on `head`, or updates `existing`. Sends nothing when `existing` already shows
/// `out`. A completed run is never reopened: when `out` is in progress again, a new run is created, and the next
/// read takes it as the App's own (the newest). Returns the run as it now stands, so a second post in the same pass
/// updates it instead of creating another.
pub fn post_check(
    gh: &Github,
    token: &Token,
    repo: &str,
    head: &str,
    existing: Option<&OwnCheck>,
    out: &CheckOutput,
) -> Result<OwnCheck, Error> {
    let (status, conclusion) = wire(out.status);
    let mut body = json!({
        "name": CHECK_NAME,
        "status": status,
        "output": { "title": out.title, "summary": out.summary, "text": out.text },
    });
    if let Some(c) = conclusion {
        body["conclusion"] = json!(c);
    }
    let reply = match existing {
        Some(e)
            if e.status == status
                && e.conclusion.as_deref() == conclusion
                && e.title == out.title
                && e.summary == out.summary
                && e.text == out.text =>
        {
            return Ok(e.clone());
        }
        Some(e) if !(e.status == "completed" && out.status == Status::InProgress) => gh.send(
            Auth::Token(token),
            "PATCH",
            &format!("/repos/{repo}/check-runs/{}", e.id),
            &body,
        )?,
        _ => {
            body["head_sha"] = json!(head);
            gh.send(
                Auth::Token(token),
                "POST",
                &format!("/repos/{repo}/check-runs"),
                &body,
            )?
        }
    };
    if !(200..=299).contains(&reply.status) {
        return Err(status_error(reply.status, &reply.body));
    }
    let id = match (reply.body["id"].as_u64(), existing) {
        (Some(id), _) => id,
        (None, Some(e)) if reply.status == 200 => e.id,
        _ => return Err(Error::Decode("GitHub's check run reply has no id".into())),
    };
    Ok(OwnCheck {
        id,
        status: status.to_string(),
        conclusion: conclusion.map(str::to_string),
        title: out.title.clone(),
        summary: out.summary.clone(),
        text: out.text.clone(),
    })
}

/// GitHub's message for a refusal, or its status when it sent none.
fn refusal(reply: &Reply) -> String {
    match reply.body["message"].as_str().unwrap_or_default() {
        m if m.trim().is_empty() => format!("GitHub answered HTTP {}", reply.status),
        m => m.to_string(),
    }
}

/// How a merge attempt ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Merge {
    /// GitHub merged it.
    Merged,
    /// The head moved since the verdict (GitHub's 409): nothing merged; the next poll judges the new head.
    HeadMoved(String),
    /// GitHub refused (405, 422, ...), with its message.
    Refused(String),
}

/// `PUT /repos/{repo}/pulls/{pr}/merge` with `sha: head` and the rule's method.
pub fn merge(
    gh: &Github,
    token: &Token,
    repo: &str,
    pr: u64,
    head: &str,
    method: Method,
) -> Result<Merge, Error> {
    let body = json!({ "sha": head, "merge_method": method_name(method) });
    let reply = gh.send(
        Auth::Token(token),
        "PUT",
        &format!("/repos/{repo}/pulls/{pr}/merge"),
        &body,
    )?;
    match reply.status {
        200 => Ok(Merge::Merged),
        409 => Ok(Merge::HeadMoved(refusal(&reply))),
        403 | 405 | 422 => Ok(Merge::Refused(refusal(&reply))),
        _ => Err(status_error(reply.status, &reply.body)),
    }
}

/// The comment posted once GitHub confirms a merge: the rule, the merge method, the merged head (7 characters) and a
/// line for each thing the rule checked that held (`met`). The rule's name and the lines come from the rules file and
/// pull request content, so they show as written ([`literal`]) and the comment is cut to GitHub's limit, with a last
/// line counting the lines left out.
pub fn merge_comment(rule: &str, method: Method, head: &str, met: &[String]) -> String {
    let short: String = head.chars().take(7).collect();
    let mut out = format!(
        "**Auto-merged** by Slice merge under rule **{}** ({}, at {short}).",
        literal(&clip(rule, LONGEST_FIELD)),
        method_name(method)
    );
    let lines: Vec<String> = met.iter().map(|line| literal(line)).collect();
    let total: usize = out.len() + lines.iter().map(|l| l.len() + 7).sum::<usize>();
    let budget = if total <= MAX_COMMENT {
        MAX_COMMENT
    } else {
        MAX_COMMENT - FOOTER_ROOM
    };
    for (i, line) in lines.iter().enumerate() {
        let gap = if i == 0 { "\n\n" } else { "\n" };
        // `- ✓ ` is 6 bytes.
        if out.len() + gap.len() + 6 + line.len() > budget {
            out.push_str(&format!(
                "\n- …and {} more left out: GitHub limits a comment's length",
                lines.len() - i
            ));
            return out;
        }
        out.push_str(gap);
        out.push_str("- \u{2713} ");
        out.push_str(line);
    }
    out
}

/// `text` as Markdown that renders it as written, on one line, and mentions no one: control characters and line
/// breaks become spaces, each character Markdown or GitHub reads specially gets a backslash, and an invisible word
/// joiner follows each `@` so GitHub doesn't turn `@name` into a mention (a backslash doesn't stop that).
fn literal(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\u{2028}' | '\u{2029}' => out.push(' '),
            c if c.is_control() => out.push(' '),
            '@' => out.push_str("\\@\u{2060}"),
            '\\' | '`' | '*' | '_' | '[' | ']' | '<' | '>' | '#' | '!' | '|' | '~' | '&' | '$'
            | ':' => {
                out.push('\\');
                out.push(c);
            }
            c => out.push(c),
        }
    }
    out
}

/// `POST /repos/{repo}/issues/{pr}/comments`: one comment on the pull request's conversation.
pub fn comment(gh: &Github, token: &Token, repo: &str, pr: u64, body: &str) -> Result<(), Error> {
    let reply = gh.send(
        Auth::Token(token),
        "POST",
        &format!("/repos/{repo}/issues/{pr}/comments"),
        &json!({ "body": body }),
    )?;
    match reply.status {
        200..=299 => Ok(()),
        status => Err(status_error(status, &reply.body)),
    }
}

/// `PUT /repos/{repo}/pulls/{pr}/update-branch` with `expected_head_sha: head`. Inner `Err`: GitHub refused, with its
/// message.
pub fn update_branch(
    gh: &Github,
    token: &Token,
    repo: &str,
    pr: u64,
    head: &str,
) -> Result<Result<(), String>, Error> {
    let body = json!({ "expected_head_sha": head });
    let reply = gh.send(
        Auth::Token(token),
        "PUT",
        &format!("/repos/{repo}/pulls/{pr}/update-branch"),
        &body,
    )?;
    match reply.status {
        202 => Ok(Ok(())),
        403 | 422 => Ok(Err(refusal(&reply))),
        _ => Err(status_error(reply.status, &reply.body)),
    }
}

#[cfg(test)]
mod tests;
