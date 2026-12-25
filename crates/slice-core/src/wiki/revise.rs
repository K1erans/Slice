//! Changing one page after a merge: the edit job returns small replacements, and code checks them like a new page's
//! text, with one [reason check](super::write). Only sentences the edit added or changed may be corrected or removed;
//! every other byte of the page stays.

mod compare;
mod prompt;
mod rejected;
mod reply;

use super::copy::CleanCopy;
use super::judge::PageText;
use super::merged::Merged;
use super::plan::{JobKind, RunJob, Runner, Worked};
use super::proposal::{Edits, Rejection, apply};
use super::setup::Note;
use super::write::sources::{Repository, Sources};
use super::write::{Before, Budget, Checked, Draft, Jobs, Removed};
use super::{Reason, Source, text};
use crate::job::{JobError, JobErrorKind};
use compare::{Hunk, Piece};
use prompt::Prompt;
use rejected::{Refused, Rests};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::ops::Range;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviseRequest {
    pub copy: CleanCopy,
    pub runner: Runner,
    /// Its sources stand where they do at the copy's commit, but for lines that are gone.
    pub page: PageText,
    /// The page's saved text. It differs from `page.body` while edits are pending.
    pub saved: String,
    /// The pending edits, which the new ones replace.
    pub pending: Option<Edits>,
    /// The first id for a new source ([`super::Page::next_source`]).
    pub next_source: u64,
    /// The page check that asked for this: its reason and evidence.
    pub reason: String,
    pub evidence: String,
    /// The wiki's other pages, by title with their questions.
    pub others: Vec<(String, Vec<String>)>,
    pub merged: Merged,
    /// What people turned down on this page. One counts while [`Files::still_reads`](super::files::Files::still_reads)
    /// its sources: a change that replaces some of the same text and cites no other code is left out.
    pub rejected: Vec<Rejection>,
    /// Globs of paths AutoWiki ignores.
    pub skip: Vec<String>,
    /// Standing instructions from the setup (sent after fixed rules; never disable checks).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub instructions: Vec<String>,
    /// Project notes from the setup (valid sources for facts, reasons and commands).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<Note>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Revised {
    /// From [`ReviseRequest::saved`] to the new text, pending edits included. No changes: the page is right as it is, or
    /// all of them were turned down before.
    pub edits: Edits,
    /// What the checks took out of the new text.
    pub removed: Vec<Removed>,
    /// Changes left out because a person turned the same ones down and the code they rest on reads the same.
    pub turned_down: usize,
}

/// Runs the edit job and the reason check, each twice at most.
pub fn revise(run: &mut RunJob, request: &ReviseRequest) -> Worked<Revised> {
    let ReviseRequest {
        copy, runner, skip, ..
    } = request;
    Jobs::work(
        run,
        copy,
        runner,
        skip,
        Budget::EachKind,
        |jobs, repository| {
            let repository = repository.hearing(&said(request)).with_notes(&request.notes);
            Revision::new(request, &repository)?.revised(jobs)
        },
    )
}

/// What the merged pull requests say. Of an older one that the page rests on, only the words its reasons quote are known.
fn said(request: &ReviseRequest) -> BTreeMap<u32, String> {
    let mut said: BTreeMap<u32, String> = BTreeMap::new();
    for reason in &request.page.reasons {
        if let Some(Source::PullRequest { number }) = request.page.sources.get(&reason.source) {
            let known = said.entry(*number).or_default();
            known.push_str(&reason.quote);
            known.push_str("\n\n");
        }
    }
    let merged = request.merged.prs.iter();
    said.extend(merged.map(|pr| (pr.number, pr.text())));
    said
}

fn failed(kind: JobErrorKind, message: impl Into<String>) -> JobError {
    JobError {
        kind,
        message: message.into(),
    }
}

/// One page's change. Its text exists in four versions: as saved, with the pending edits (the page the job sees), as the
/// job changed it, and after the checks.
struct Revision<'a> {
    request: &'a ReviseRequest,
    repository: &'a Repository,
    /// From the saved text to the page, each with its place in the pending edits.
    pending: Vec<(Hunk, usize)>,
}

/// The job's answer as it goes into the checks.
struct Intake<'a> {
    draft: Draft<'a>,
    /// The page with the replacements made that nobody turned down.
    body: String,
    /// Where they stand on the page, with the pull request behind each.
    places: Vec<(Hunk, Option<u32>)>,
    turned_down: usize,
}

impl<'a> Revision<'a> {
    fn new(request: &'a ReviseRequest, repository: &'a Repository) -> Result<Self, JobError> {
        let edits = request.pending.as_ref().map_or(&[][..], |e| &e.changes);
        let page = &request.page;
        let pending = compare::made(&request.saved, edits)
            .filter(|_| apply(&request.saved, edits).as_ref() == Some(&page.body))
            .ok_or_else(|| {
                failed(
                    JobErrorKind::Failed,
                    "The page's text and its pending changes don't fit together.",
                )
            })?;
        Ok(Revision {
            request,
            repository,
            pending,
        })
    }

    fn revised(&self, jobs: &mut Jobs) -> Result<Revised, JobError> {
        let page = &self.request.page;
        let prompt = Prompt::new(self.request, self.repository);
        let mut wrong: Option<&str> = None;
        loop {
            let mut intake = jobs
                .ask(
                    JobKind::Edit,
                    |now| prompt.ask(now.or(wrong)),
                    |answer| self.take(reply::read(answer)?),
                )
                .map_err(|e| self.explained(e))?;
            intake.draft.check_reasons(jobs, &page.title)?;
            let checked = intake.draft.finish();
            let checked = checked.filter(|now| self.keeps_the_page(&intake.body, &now.body));
            if let Some(checked) = checked {
                return self.result(checked, &intake.places, intake.turned_down);
            }
            wrong = Some(
                "A sentence you wrote gave a reason that no source states. Taking it out would have taken text along \
                 that was on the page before. Give no reason without a source, and don't change a line that introduces a \
                 list, table or code block unless it is wrong.",
            );
            if jobs.tries(JobKind::Edit) == 0 || jobs.tries(JobKind::ReasonCheck) == 0 {
                return Err(self.explained(failed(JobErrorKind::InvalidOutput, "")));
            }
        }
    }

    /// An unusable answer in words that fit an edit.
    fn explained(&self, error: JobError) -> JobError {
        match error.kind {
            JobErrorKind::InvalidOutput => failed(
                error.kind,
                format!(
                    "{} didn't return changes that fit this page, so it stays as it was.",
                    self.request.runner.harness.name()
                ),
            ),
            _ => error,
        }
    }

    /// Whether the checks left what was on the page, as `was` still has it, and some text.
    fn keeps_the_page(&self, was: &str, now: &str) -> bool {
        let page = &self.request.page.body;
        let empty = |body: &str| text::sentences(body).is_empty();
        Before::of(page).stays(was, now) && (!empty(now) || empty(page))
    }

    /// Makes the replacements, but for those someone turned down, and runs the checks that need no job. `Err`: why the
    /// answer can't be used.
    fn take(&self, answer: reply::Answer) -> Result<Intake<'a>, String> {
        let ReviseRequest {
            page, next_source, ..
        } = self.request;
        let changes = reply::changes(&page.body, answer.replacements, &self.request.merged)?;
        let wanted = apply(&page.body, &changes).ok_or("Two of your replacements overlap.")?;
        let places = compare::made(&page.body, &changes).ok_or("The replacements don't fit.")?;
        if wanted.len() > reply::BODY_LIMIT.max(page.body.len()) {
            return Err("The page would be far too long.".into());
        }

        // The page keeps every source it ever had. The checks need those that the text cites, or did before the edit.
        let mut cited = text::cited(&page.body);
        cited.extend(text::cited(&wanted));
        let used = page.sources.iter().filter(|(id, _)| cited.contains(*id));
        let mut sources = Sources::of_page(self.repository, used, *next_source);
        sources.declare_all(&answer.sources);
        let mut hunks = compare::hunks(&page.body, &wanted);
        let all = hunks.len();
        let refused = Refused::new(&self.request.rejected, &self.request.saved, self.repository);
        let pending: Vec<Hunk> = self.pending.iter().map(|(hunk, _)| hunk.clone()).collect();
        hunks.retain(|hunk| {
            let (old, new) = (&page.body[hunk.old.clone()], &wanted[hunk.new.clone()]);
            let named = text::cited(new);
            let mut rests = Rests::default();
            for id in rests_on((&page.body, &hunk.old), (&wanted, &hunk.new)) {
                let meant = named.contains(&id).then(|| sources.meant(&id)).flatten();
                let id = meant.unwrap_or(id);
                match sources.get(&id) {
                    Some(source) => rests.on.push(source),
                    None => rests
                        .gone
                        .extend(page.sources.get(&id).and_then(Source::lines)),
                }
            }
            !refused.has(&compare::back(&pending, &hunk.old), old, new, &rests)
        });
        let body = compare::with(&page.body, &wanted, &hunks);

        let untouched: Vec<_> = places.iter().map(|(hunk, _)| hunk.old.clone()).collect();
        if !Before::outside(&page.body, &untouched).is_in(&body) {
            return Err(
                "With your replacements, sentences you didn't touch would read as part of something else, such as a \
                 code block, a code span or a link that never closes."
                    .into(),
            );
        }
        let titles: Vec<&str> = self
            .request
            .others
            .iter()
            .map(|(title, _)| title.as_str())
            .collect();
        let mut draft = Draft::new(body.clone(), sources, Before::of(&page.body), &titles);
        if !self.keeps_the_page(&body, &draft.body) {
            return Err(
                "A statement you wrote cites no source that exists. Taking it out would have taken text along that was \
                 on the page before."
                    .into(),
            );
        }
        draft.place_declared(&answer.reasons, &[]);
        Ok(Intake {
            draft,
            body,
            places: places
                .into_iter()
                .map(|(hunk, i)| (hunk, changes[i].pr))
                .collect(),
            turned_down: all - hunks.len(),
        })
    }

    /// The checked page as edits of the saved one.
    fn result(
        &self,
        checked: Checked,
        places: &[(Hunk, Option<u32>)],
        turned_down: usize,
    ) -> Result<Revised, JobError> {
        let ReviseRequest { page, saved, .. } = self.request;
        let body = &checked.body;
        let waiting = self.request.pending.as_ref();
        let mut sources = checked.sources;
        let cited = text::cited(body);
        for (id, source) in page.sources.iter().filter(|(id, _)| cited.contains(*id)) {
            // One whose lines are gone wasn't among those checked.
            sources.entry(id.clone()).or_insert_with(|| source.clone());
        }
        let is_pending = |id: &String| waiting.is_some_and(|edits| edits.sources.contains_key(id));
        let reasons = self.reasons(body, &sources, checked.reasons);
        let as_it_was = |id: &String, source: &Source| {
            page.sources.get(id).is_some_and(|own| own.same_as(source))
        };
        sources.retain(|id, source| is_pending(id) || !as_it_was(id, source));

        let made = compare::hunks(&page.body, body);
        let pending: Vec<Hunk> = self.pending.iter().map(|(hunk, _)| hunk.clone()).collect();
        let mut pieces = Vec::new();
        for joined in compare::joined(&pending, &made) {
            let hunk = joined.hunk;
            if saved[hunk.old.clone()] == body[hunk.new.clone()] {
                continue;
            }
            let before = joined.first.iter().map(|i| self.pending[*i].1);
            let before = before.filter_map(|i| waiting?.changes.get(i));
            let old_pr = before.clone().find_map(|change| change.pr);
            let (pr, ids) = match joined.second.is_empty() {
                true => (
                    old_pr,
                    before.flat_map(|change| change.sources.clone()).collect(),
                ),
                false => {
                    let mut prs = joined.second.iter().map(|i| pr_of(&made[*i], places));
                    (
                        prs.find_map(|pr| pr).or(old_pr),
                        rests_on((saved, &hunk.old), (body, &hunk.new)),
                    )
                }
            };
            // An id nobody will find any more isn't named: it was a pending source that no text uses now.
            let known = |id: &String| {
                sources.contains_key(id) || page.sources.contains_key(id) && !is_pending(id)
            };
            pieces.push(Piece {
                hunk,
                pr,
                sources: ids.into_iter().filter(known).collect(),
            });
        }
        let changes = compare::changes(saved, body, pieces);
        if apply(saved, &changes).as_ref() != Some(body) {
            return Err(failed(
                JobErrorKind::Failed,
                "Slice couldn't turn the new text into changes to the page, so it stays as it was.",
            ));
        }
        Ok(Revised {
            edits: Edits {
                changes,
                sources,
                reasons,
            },
            removed: checked.removed,
            turned_down,
        })
    }

    /// The reasons of the whole page: those it had whose sentence and source still stand, then the `new` ones.
    fn reasons(
        &self,
        body: &str,
        sources: &BTreeMap<String, Source>,
        new: Vec<Reason>,
    ) -> Vec<Reason> {
        let sentences = text::sentences(body);
        let words: Vec<String> = sentences
            .into_iter()
            .map(|s| text::plain(&body[s]))
            .collect();
        let stands = |reason: &&Reason| {
            let source = sources.get(&reason.source);
            source.is_some_and(|s| s.lines().is_none_or(|lines| self.repository.reads(lines)))
                && words.iter().enumerate().any(|(n, sentence)| {
                    *sentence == reason.text && text::leans_on(body, n).contains(&reason.source)
                })
        };
        let old = self.request.page.reasons.iter().filter(stands);
        // The newer words for the same reason win.
        let same = |a: &Reason, b: &Reason| (&a.text, &a.source) == (&b.text, &b.source);
        let mut out: Vec<Reason> = old
            .filter(|old| !new.iter().any(|new| same(old, new)))
            .cloned()
            .collect();
        out.extend(new);
        out
    }
}

/// The ids that a change of `old` to `new`, each a range of its text, rests on. For text that only goes, those of the old
/// text: a person who turns it down hears of it again when their code changes.
fn rests_on(old: (&str, &Range<usize>), new: (&str, &Range<usize>)) -> Vec<String> {
    let ids = rest_of(new.0, new.1);
    match ids.is_empty() {
        true => rest_of(old.0, old.1),
        false => ids,
    }
}

/// The ids in `range` of `body`, or without any, those its sentences lean on.
fn rest_of(body: &str, range: &Range<usize>) -> Vec<String> {
    let mut ids = text::cited(&body[range.clone()]);
    if ids.is_empty() {
        let sentences = text::sentences(body).into_iter().enumerate();
        let within = sentences.filter(|(_, s)| s.start < range.end && range.start < s.end);
        // Each one reads the whole page, and the first few say it.
        ids.extend(within.take(20).flat_map(|(n, _)| text::leans_on(body, n)));
    }
    ids.into_iter().collect()
}

/// The pull request of the replacement that `hunk` came from: the closest one, for the checks may have moved an end.
fn pr_of(hunk: &Hunk, places: &[(Hunk, Option<u32>)]) -> Option<u32> {
    let far = |place: &Hunk| {
        let after = place.old.start.saturating_sub(hunk.old.end);
        after + hunk.old.start.saturating_sub(place.old.end)
    };
    let closest = places
        .iter()
        .min_by_key(|(place, pr)| (far(place), pr.is_none()));
    closest.and_then(|(_, pr)| *pr)
}

#[cfg(all(test, unix))]
mod tests;
