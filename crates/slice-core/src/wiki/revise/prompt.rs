//! What the edit job is asked.

use super::ReviseRequest;
use crate::wiki::Source;
use crate::wiki::ask::{fenced, fill};
use crate::wiki::changes::{Changes, Hunk};
use crate::wiki::text::cited;
use crate::wiki::write::prompt::{
    Ask, code, instructions_block, left_out, line, list, notes_block, others, questions, schema,
};
use crate::wiki::write::sources::Repository;

const EDIT: &str = include_str!("../prompts/edit.md");
const EDIT_SCHEMA: &str = include_str!("../prompts/edit.schema.json");

/// The parts that stay the same when the job is asked again.
pub struct Prompt<'a> {
    request: &'a ReviseRequest,
    sources: String,
    patch: String,
}

impl<'a> Prompt<'a> {
    pub fn new(request: &'a ReviseRequest, repository: &Repository) -> Self {
        // Without its own baseline (rewritten history), what the update as a whole covers.
        let changes = [&request.page.baseline, &request.merged.from]
            .into_iter()
            .find_map(|from| {
                let (root, to) = (&request.copy.root, &request.copy.commit);
                Changes::between(root, from, to, &request.skip).ok()
            });
        let patch = changes.as_ref().and_then(|changes| changes.prompt().ok());
        Prompt {
            request,
            sources: sources(request, repository, changes.as_ref()),
            patch: patch.unwrap_or_else(|| {
                "(They can't be shown. Read the files in your working directory.)".into()
            }),
        }
    }

    /// `wrong`: why the last answer couldn't be used.
    pub fn ask(&self, wrong: Option<&str>) -> Ask {
        let ReviseRequest {
            page,
            others: pages,
            ..
        } = self.request;
        let again = wrong.map_or_else(String::new, |wrong| {
            format!(
                "## This time\n\nYour last answer could not be used, and nothing of it was kept. {wrong}\n\nAnswer again \
                 in full.\n\n"
            )
        });
        let why = format!("{} {}", self.request.reason, self.request.evidence);
        let instructions = instructions_block(&self.request.instructions);
        let notes = notes_block(&self.request.notes);
        Ask {
            prompt: fill(
                EDIT,
                &[
                    ("title", &line(&page.title)),
                    ("group", &line(&page.group)),
                    ("questions", &questions(&page.questions)),
                    ("others", &others(pages)),
                    ("skip", &left_out(&self.request.skip)),
                    ("instructions", &instructions),
                    ("notes", &notes),
                    ("next", &self.request.next_source.to_string()),
                    ("again", &again),
                    ("why", &fenced("text", why.trim(), 10_000)),
                    ("body", &fenced("markdown", &page.body, usize::MAX)),
                    ("sources", &self.sources),
                    ("merged", &self.request.merged.prompt()),
                    ("patch", &self.patch),
                ],
            ),
            schema: schema(EDIT_SCHEMA),
        }
    }
}

/// The sources the text cites, one a line.
fn sources(request: &ReviseRequest, repository: &Repository, changes: Option<&Changes>) -> String {
    let body = cited(&request.page.body);
    let used = request
        .page
        .sources
        .iter()
        .filter(|(id, _)| body.contains(*id));
    list(used.map(|(id, source)| {
        let what = match source {
            Source::Code(lines) | Source::Document(lines) => {
                let place = format!("{} lines {}-{}", code(&lines.path), lines.start, lines.end);
                let changed = || {
                    let mut files = changes.iter().flat_map(|c| &c.files);
                    let file = files.find(|f| f.new.as_ref() == Some(&lines.path));
                    file.is_some_and(|f| f.hunks.iter().any(|h| touches(h, lines.start, lines.end)))
                };
                match repository.reads(lines) {
                    false => format!("{} (gone)", code(&lines.path)),
                    true if changed() => format!("{place} (changed: check them)"),
                    true => place,
                }
            }
            Source::PullRequest { number } => format!("pull request #{number}"),
            Source::Commit { id } => format!("commit {}", line(id)),
            Source::Note(note) => format!("a project note: {}", line(&note.text)),
        };
        format!("- [^{id}]: {what}")
    }))
}

/// Whether the hunk changed one of the lines `start` to `end`, or took some out between them.
fn touches(hunk: &Hunk, start: u32, end: u32) -> bool {
    let (after, count) = (hunk.new.after, hunk.new.count);
    match count {
        0 => start <= after && after < end,
        _ => after < end && start <= after.saturating_add(count),
    }
}
