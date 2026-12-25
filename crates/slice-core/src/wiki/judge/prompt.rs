//! What the judge job is asked. Text from the wiki, the repository and GitHub stands in fences or on one clean line,
//! and is called data.

use super::find::Found;
use super::{PageText, Why};
use crate::job::clean;
use crate::wiki::affected::sources;
use crate::wiki::ask::{fenced, fill};
use crate::wiki::write::prompt::{instructions_block, notes_block};
use crate::wiki::{Lines, PageId, Source};

const PROMPT: &str = include_str!("../prompts/judge.md");
pub const SCHEMA: &str = include_str!("../prompts/judge.schema.json");

/// The most uncovered files that are named.
const UNCOVERED: usize = 200;

/// About every listed page, the other pages and the files no page cites.
pub fn all(found: &Found) -> Result<String, String> {
    let (listed, others): (Vec<_>, Vec<_>) = found
        .request
        .pages
        .iter()
        .zip(&found.checks)
        .partition(|(_, check)| !check.listed.is_empty());
    let listed: Vec<String> = listed
        .into_iter()
        .map(|(page, check)| entry(found, page, &check.listed))
        .collect();
    let others = others.into_iter().map(|(page, _)| {
        let questions = line(&page.questions.join(" / "), 1500);
        format!("- `{}` {}: {questions}", page.id, line(&page.title, 200))
    });
    let mut files: Vec<String> = found.uncovered.iter().map(|f| code(f)).collect();
    let more = files.len().saturating_sub(UNCOVERED);
    files.truncate(UNCOVERED);
    let mut files: Vec<String> = files.iter().map(|file| format!("- {file}")).collect();
    if more > 0 {
        files.push(format!("- … {more} more"));
    }
    let mut parts = vec![
        "## Pages to check".to_owned(),
        or_none(listed, "\n\n"),
        "## The wiki's other pages".to_owned(),
        or_none(others.collect(), "\n"),
        "## Changed files that no page cites".to_owned(),
        or_none(files, "\n"),
    ];
    let request = found.request;
    if !request.archived.is_empty() {
        let titles = request
            .archived
            .iter()
            .map(|t| format!("- {}", line(t, 200)));
        parts.push(
            "## Archived pages\n\nPeople took these out of the wiki. Don't create them again. A page \
             listed because it links to one of them is a **change**: the link leads nowhere."
                .to_owned(),
        );
        parts.push(or_none(titles.collect(), "\n"));
    }
    let declined: Vec<String> = found
        .declined
        .iter()
        .map(|page| {
            let questions = line(&page.questions.join(" / "), 1500);
            format!("- {}: {questions}", line(&page.title, 200))
        })
        .collect();
    if !declined.is_empty() {
        parts.push(
            "## New pages that are settled already\n\nPeople turned these down, or will still get them offered. Don't \
             create them, under any title."
                .to_owned(),
        );
        parts.push(declined.join("\n"));
    }
    if !request.asked.is_empty() {
        let already: Vec<String> = request
            .asked
            .iter()
            .map(|q| match q.pr {
                Some(pr) => format!("- PR #{pr}: {}", line(&q.question, 300)),
                None => format!("- {}", line(&q.question, 300)),
            })
            .collect();
        parts.push(
            "## Questions already asked\n\nDon't ask these again, and don't ask another question for any PR listed \
             below."
                .to_owned(),
        );
        parts.push(already.join("\n"));
    }
    finish(found, &parts.join("\n\n"), "")
}

/// About the listed pages `missing` alone, after an answer that left them out.
pub fn again(found: &Found, missing: &[PageId]) -> Result<String, String> {
    let pages = found.request.pages.iter().zip(&found.checks);
    let entries: Vec<String> = pages
        .filter(|(page, _)| missing.contains(&page.id))
        .map(|(page, check)| entry(found, page, &check.listed))
        .collect();
    let again = "\n## This time\n\nThe other pages were judged already. The last answer had no usable entry for the \
                 pages below. Return one entry for each of them, with a `reason`, and with `evidence` for a \
                 **change**. Leave `create` empty.\n";
    let pages = format!("## Pages to check\n\n{}", entries.join("\n\n"));
    finish(found, &pages, again)
}

fn finish(found: &Found, pages: &str, again: &str) -> Result<String, String> {
    let request = found.request;
    let skip: Vec<String> = request.skip.iter().map(|glob| code(glob)).collect();
    let skip = match skip.is_empty() {
        true => String::new(),
        false => format!(
            "\nThe person who set up this wiki left out the paths that match these patterns. Don't open them, and don't \
             judge a page by anything in them: {}\n",
            skip.join(", ")
        ),
    };
    let patch = match &found.changes {
        Some(changes) => changes
            .prompt()
            .map_err(|_| "Slice can't read what changed in the repository.")?,
        None => "(none)".to_owned(),
    };
    let instructions = instructions_block(&request.instructions);
    let notes = notes_block(&request.notes);
    Ok(fill(
        PROMPT,
        &[
            ("skip", &skip),
            ("instructions", &instructions),
            ("notes", &notes),
            ("again", again),
            ("pages", pages),
            ("pr", &request.merged.prompt()),
            ("patch", &patch),
        ],
    ))
}

/// A page in full, with why it is listed.
fn entry(found: &Found, page: &PageText, listed: &[Why]) -> String {
    let anchors = found.anchors(page.id);
    let why: Vec<String> = listed
        .iter()
        .map(|why| line(&why.to_string(), 600))
        .collect();
    let mut out = format!(
        "### {}\n\n- id: `{}`\n- group: {}\n- questions: {}\n- why it is listed: {}\n\n{}",
        line(&page.title, 200),
        page.id,
        line(&page.group, 200),
        line(&page.questions.join(" / "), 3000),
        why.join("; "),
        fenced("markdown", &page.body, usize::MAX),
    );
    let sources = sources(page).into_iter().map(|(id, source)| {
        let now = anchors.and_then(|a| a.sources.get(id)).unwrap_or(source);
        format!("- [^{id}]: {}", rests_on(found, now))
    });
    out.push_str(&format!(
        "\n\nSources:\n{}",
        or_none(sources.collect(), "\n")
    ));
    let comments: Vec<String> = page
        .reasons
        .iter()
        .filter_map(|reason| {
            let same = |now: &&crate::wiki::Reason| {
                (&now.text, &now.source, &now.quote)
                    == (&reason.text, &reason.source, &reason.quote)
            };
            let now = anchors.and_then(|a| a.reasons.iter().find(same));
            let comment = now.unwrap_or(reason).comment.as_ref()?;
            listed
                .contains(&Why::CommentCode(comment.path.clone()))
                .then(|| {
                    format!(
                        "- The sentence \"{}\" rests on the comment \"{}\" in {}",
                        line(&reason.text, 1000),
                        line(&reason.quote, 1000),
                        place(comment)
                    )
                })
        })
        .collect();
    if !comments.is_empty() {
        out.push_str(&format!(
            "\n\nReasons taken from a code comment, where the code around it changed:\n{}",
            comments.join("\n")
        ));
    }
    out
}

fn rests_on(found: &Found, source: &Source) -> String {
    match source {
        Source::Code(lines) | Source::Document(lines) => {
            let gone = match found.after.reads(lines) {
                true => "",
                false => " (gone)",
            };
            format!("{}{gone}", place(lines))
        }
        Source::PullRequest { number } => format!("pull request #{number}"),
        Source::Commit { id } => format!("commit {}", line(id, 64)),
        Source::Note(note) => format!("a project note: {}", line(&note.text, 1000)),
    }
}

fn place(lines: &Lines) -> String {
    format!("{} lines {}-{}", code(&lines.path), lines.start, lines.end)
}

fn or_none(items: Vec<String>, between: &str) -> String {
    match items.is_empty() {
        true => "(none)".to_owned(),
        false => items.join(between),
    }
}

/// `text` on one line.
fn line(text: &str, max: usize) -> String {
    clean(text, max)
}

/// A path as inline code.
fn code(path: &str) -> String {
    format!("`{}`", line(path, 500).replace('`', "'"))
}
