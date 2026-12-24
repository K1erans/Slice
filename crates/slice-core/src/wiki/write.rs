//! Writing one page: the page job, the reason check, and every check in code before the page may be saved.
//!
//! Model output is untrusted. Whatever a check can't confirm in the repository is corrected or removed, and what was
//! removed is returned, so a person can put it back.
//!
//! The order: the page job; citations ([`sources`]), links and commands, in code; the reasons the job declared, whose
//! citations are corrected; the reason check, asked once more about what it left open; then every removal at once.

mod commands;
mod comments;
mod links;
mod prompt;
mod quote;
mod reply;
mod shell;
mod shorten;
mod sources;

use super::copy::CleanCopy;
use super::files::Files;
use super::plan::{JobKind, JobUse, Planned, RunJob, Runner, Worked};
use super::text::{self, Becomes, Change, Edited};
use super::{Reason, Source, ask};
use crate::job::{JobError, JobErrorKind, clean, error};
use prompt::{Again, Ask};
use reply::{Entry, Verdict};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sources::{Place, Repository, Sources};
use std::collections::{BTreeMap, BTreeSet};

/// The most questions a page may leave open.
const GAPS: usize = 20;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageRequest {
    pub copy: CleanCopy,
    pub runner: Runner,
    pub page: Planned,
    /// The wiki's other pages, by title with their questions: what it may link to, and whose subjects it leaves alone.
    pub others: Vec<(String, Vec<String>)>,
    /// Globs of paths AutoWiki ignores: nothing in them counts as a source.
    pub skip: Vec<String>,
}

/// A page that passed every check.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WrittenPage {
    /// Markdown with `[^id]` markers, without the title.
    pub body: String,
    /// By the ids in the markers. Every one is used.
    pub sources: BTreeMap<String, Source>,
    pub reasons: Vec<Reason>,
    /// Questions the repository doesn't answer.
    pub gaps: Vec<String>,
    pub removed: Vec<Removed>,
}

/// A sentence the checks took out, or a code block that a removed sentence introduced.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Removed {
    /// As the page job wrote it, markers included. They have the ids of [`WrittenPage::sources`]; one whose source
    /// the page doesn't have any more is left out.
    pub sentence: String,
    /// What stands there now: the sentence without its unstated part. Empty when all of it went.
    pub instead: String,
    pub why: RemovedWhy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemovedWhy {
    /// It gives a reason that nothing in the repository states.
    ReasonNotStated,
    /// The reason check said a source states it, twice, and Slice couldn't find the words.
    QuoteNotFound,
    /// The lines it cited don't exist.
    SourceGone,
}

/// The hash a citation keeps of its lines' text, joined with `\n`.
pub fn lines_hash(text: &str) -> String {
    blake3::hash(text.as_bytes()).to_hex().to_string()
}

/// Writes and checks one page. Each job is tried twice before the page fails; a usage limit, a sign-out or a cancel
/// fails it at once.
pub fn write(run: &mut RunJob, request: &PageRequest) -> Worked<WrittenPage> {
    let mut jobs = Jobs {
        run,
        request,
        unread: Vec::new(),
        done: Vec::new(),
    };
    let result = Files::at(&request.copy.root, &request.copy.commit)
        .map_err(|_| JobError {
            kind: JobErrorKind::Failed,
            message: "Slice can't read its copy of the repository.".into(),
        })
        .and_then(|files| {
            jobs.unread = files.sparing_folders(&request.skip);
            let repository = Repository::new(files.skipping(&request.skip), &request.copy.root);
            checked_page(&mut jobs, &repository)
        });
    Worked {
        result,
        jobs: jobs.done,
    }
}

fn checked_page(jobs: &mut Jobs, repository: &Repository) -> Result<WrittenPage, JobError> {
    let request = jobs.request;
    let mut draft = jobs.ask(JobKind::Page, prompt::page(request), |answer| {
        Draft::new(reply::read(answer)?, request, repository)
    })?;
    draft.place_declared();

    let mut check = |draft: &Draft, again: &[Again]| {
        let ask = prompt::reason_check(&request.page.title, &draft.body, &draft.sources, again);
        jobs.ask(JobKind::ReasonCheck, ask, |answer| {
            Some(reply::read::<reply::ReasonCheck>(answer)?.checked)
        })
    };
    let entries = check(&draft, &[])?;
    let again = draft.hear(&entries);
    if !again.is_empty() {
        let asked: BTreeSet<i64> = again.iter().map(|a| a.number as i64).collect();
        let mut entries = check(&draft, &again)?;
        entries.retain(|entry| asked.contains(&entry.n));
        draft.hear(&entries);
    }
    draft
        .finish()
        .ok_or_else(|| error(request.runner.harness, JobErrorKind::InvalidOutput, None))
}

/// Runs the page's jobs and keeps count of them.
struct Jobs<'a, 'r> {
    run: &'a mut RunJob<'r>,
    request: &'a PageRequest,
    /// The globs of `request.skip` that a rule can keep the jobs from reading.
    unread: Vec<String>,
    done: Vec<JobUse>,
}

impl Jobs<'_, '_> {
    /// The first usable answer of two tries.
    fn ask<T>(
        &mut self,
        kind: JobKind,
        ask: Ask,
        read: impl Fn(&Value) -> Option<T>,
    ) -> Result<T, JobError> {
        let PageRequest { copy, runner, .. } = self.request;
        let job = ask::job(runner, copy, self.unread.clone(), ask.prompt, ask.schema);
        let worked = ask::ask(self.run, kind, &job, read);
        self.done.extend(worked.jobs);
        worked.result
    }
}

/// A reason with the place of its words.
#[derive(Clone)]
struct Found {
    quote: String,
    place: Place,
}

/// What the reason check said about a sentence so far. The sentence without what is wrong, as each entry about it
/// proposed, stands in `not_stated` and `lost`; an empty text or list removes the sentence.
#[derive(Default)]
struct Heard {
    /// The reasons a source states.
    found: Vec<Found>,
    /// Set when it gives a reason that nothing states. Nothing said later takes that back.
    not_stated: Option<Vec<String>>,
    /// Set when Slice couldn't find words the check quoted. A second check is asked about those and settles them.
    lost: Option<Vec<String>>,
    /// How many different quotes that was.
    quotes: usize,
}

impl Heard {
    /// Why part of the sentence goes, and what may stay of it.
    fn unstated(&self) -> Option<(RemovedWhy, Vec<String>)> {
        let why = match (&self.not_stated, &self.lost) {
            (Some(_), _) => RemovedWhy::ReasonNotStated,
            (None, Some(_)) => RemovedWhy::QuoteNotFound,
            (None, None) => return None,
        };
        let instead = [&self.not_stated, &self.lost].into_iter().flatten();
        Some((why, instead.flatten().cloned().collect()))
    }
}

/// A page on its way through the checks. Sentences are counted from 0 and keep their numbers until [`Draft::finish`].
struct Draft<'a> {
    body: String,
    sources: Sources<'a>,
    /// The reasons the page job declared, and the sentences it had no source for.
    declared: Vec<reply::Declared>,
    unsourced: Vec<String>,
    gaps: Vec<String>,
    removed: Vec<Removed>,
    /// Sentences that must hear from the reason check, and what becomes of one that never does.
    open: BTreeMap<usize, RemovedWhy>,
    heard: BTreeMap<usize, Heard>,
    /// Declared reasons whose words Slice found itself.
    placed: BTreeMap<usize, Vec<Found>>,
}

impl<'a> Draft<'a> {
    /// The page job's answer with its citations, links and commands checked. `None` when no page is left.
    fn new(page: reply::Page, request: &PageRequest, repository: &'a Repository) -> Option<Self> {
        let mut sources = Sources::new(repository);
        for source in &page.sources {
            if let Ok(id) = u64::try_from(source.id) {
                let lines = (source.start, source.end);
                sources.declare(id, &source.kind, &source.path, lines, &source.commit);
            }
        }
        let mut draft = Draft {
            body: reply::body(&page.body)?,
            sources,
            declared: page.reasons,
            unsourced: page.unsourced,
            gaps: page.gaps,
            removed: Vec::new(),
            open: BTreeMap::new(),
            heard: BTreeMap::new(),
            placed: BTreeMap::new(),
        };
        draft.drop_lost_citations();
        let titles: Vec<&str> = request
            .others
            .iter()
            .map(|(title, _)| title.as_str())
            .collect();
        draft.body = links::keep_working(&draft.body, &titles);
        draft.body = commands::mark(&draft.body, repository);
        (!text::sentences(&draft.body).is_empty()).then_some(draft)
    }

    /// Takes out markers without a source, and every statement that is left with none. A lead-in keeps its words: the
    /// list after "Never do these:" says the opposite without them.
    fn drop_lost_citations(&mut self) {
        let mut changes = BTreeMap::new();
        let mut first = 0;
        let parts = text::parts(&self.body);
        for (i, part) in parts.iter().enumerate() {
            let numbers = first..first + part.sentences.len();
            first = numbers.end;
            let (Some(start), Some(end)) = (part.sentences.first(), part.sentences.last()) else {
                continue;
            };
            let statement = &self.body[start.start..end.end];
            let ids = text::markers_in(statement);
            if ids.is_empty() || ids.iter().any(|(_, id)| self.sources.get(id).is_some()) {
                continue;
            }
            let mut statement = text::plain(statement);
            changes.extend(numbers.clone().map(|n| (n, gone())));
            if text::is_lead_in(&self.body, &parts, i) {
                let words = text::plain(&self.body[end.clone()]);
                statement = text::plain(&self.body[start.start..end.start]);
                let lead_in = Change {
                    becomes: Becomes::Text(words),
                    ..Change::default()
                };
                changes.insert(numbers.end - 1, lead_in);
            }
            if !statement.is_empty() {
                self.removed.push(Removed {
                    sentence: statement,
                    instead: String::new(),
                    why: RemovedWhy::SourceGone,
                });
            }
        }
        let known = |id: &str| {
            // "[^01]" names source 1 too.
            let id = id.parse::<u64>().ok()?.to_string();
            self.sources.get(&id).map(|_| id)
        };
        let edited = text::edit(&self.body, &changes);
        let sentences = text::sentences(&self.body);
        for (along, _) in edited.dropped {
            self.removed.push(Removed {
                sentence: text::plain(&self.body[sentences[along].clone()]),
                instead: String::new(),
                why: RemovedWhy::SourceGone,
            });
        }
        self.body = text::map_prose(&edited.body, |prose| text::map_markers(prose, known));
    }

    /// Corrects the citation of every declared reason whose words stand near it. The others, and the sentences the job
    /// had no source for, are left open for the reason check.
    fn place_declared(&mut self) {
        let sentences = self.sentences();
        for reason in std::mem::take(&mut self.declared) {
            let fits = |s: &String| shared_words(s, &reason.text);
            // The first of the best: `max_by_key` alone gives the last.
            let best = sentences
                .iter()
                .enumerate()
                .rev()
                .max_by_key(|(_, s)| fits(s));
            let Some((n, _)) = best.filter(|(_, s)| fits(s).is_some()) else {
                continue;
            };
            match self.place(n, &reason.quote, &[reason.source.to_string()], "") {
                Some(found) => self.placed.entry(n).or_default().push(found),
                None => {
                    self.open.insert(n, RemovedWhy::QuoteNotFound);
                }
            }
        }
        for flagged in std::mem::take(&mut self.unsourced) {
            // It may have copied two sentences at once, so every one that fits counts, unless one is the very same.
            let fits: Vec<_> = sentences
                .iter()
                .map(|s| shared_words(s, &flagged))
                .collect();
            let same = fits.iter().flatten().any(|(same, _)| *same);
            for (n, _) in fits
                .iter()
                .enumerate()
                .filter(|(_, fit)| fit.is_some_and(|f| f.0 || !same))
            {
                self.open.insert(n, RemovedWhy::ReasonNotStated);
            }
        }
    }

    /// Finds `quote` for sentence `n` and makes sure the sentence cites it.
    fn place(&mut self, n: usize, quote: &str, near: &[String], path: &str) -> Option<Found> {
        let place = self.sources.place(quote, near, path)?;
        if !text::leans_on(&self.body, n).contains(&place.id) {
            let cite = Change {
                cite: vec![place.id.clone()],
                ..Change::default()
            };
            let edited = text::edit(&self.body, &BTreeMap::from([(n, cite)]));
            // A marker can close a "[[" left open, and every later sentence would change its number.
            if text::sentences(&edited.body).len() != edited.sentences.len() {
                return None;
            }
            self.body = edited.body;
        }
        Some(Found {
            quote: clean(quote, 1000),
            place,
        })
    }

    /// Takes in what the reason check said, and returns what it has to be asked again. After a second time, what is
    /// still open goes.
    fn hear(&mut self, entries: &[Entry]) -> Vec<Again> {
        let count = self.sentences().len();
        let mut by_sentence: BTreeMap<usize, Vec<&Entry>> = BTreeMap::new();
        for entry in entries {
            // An entry for a sentence that doesn't exist says nothing.
            let n = usize::try_from(entry.n).ok().and_then(|n| n.checked_sub(1));
            if let Some(n) = n.filter(|n| *n < count) {
                by_sentence.entry(n).or_default().push(entry);
            }
        }
        let mut again: Vec<Again> = Vec::new();
        for (n, entries) in by_sentence {
            self.open.remove(&n);
            let mut lost = Vec::new();
            let mut heard = self.heard.remove(&n).unwrap_or_default();
            // A second check answers for these. With fewer entries than quotes one of them is still lost, and what may stay
            // is what this check says: the first one had no reason to say it.
            let short = entries.len() < heard.quotes;
            heard.lost = short.then(|| entries.iter().map(|e| e.instead.clone()).collect());
            for entry in entries {
                match entry.verdict {
                    Verdict::Behaviour => {}
                    Verdict::Stated => {
                        let near = text::leans_on(&self.body, n);
                        match self.place(n, &entry.quote, &near, &entry.path) {
                            Some(place) => heard.found.push(place),
                            None => {
                                let quote = clean(&entry.quote, 1000);
                                if !lost.contains(&quote) {
                                    lost.push(quote);
                                }
                                let instead = heard.lost.get_or_insert_default();
                                instead.push(entry.instead.clone());
                            }
                        }
                    }
                    Verdict::NotStated => {
                        let instead = heard.not_stated.get_or_insert_default();
                        instead.push(entry.instead.clone());
                    }
                }
            }
            heard.quotes = lost.len();
            self.heard.insert(n, heard);
            if !lost.is_empty() {
                again.push(Again {
                    number: n + 1,
                    quotes: lost,
                });
            }
        }
        again.extend(self.open.keys().map(|n| Again {
            number: n + 1,
            quotes: Vec::new(),
        }));
        again.sort_by_key(|a| a.number);
        again
    }

    /// The page without what nothing states. `None` when nothing is left of it.
    fn finish(mut self) -> Option<WrittenPage> {
        let old = self.sentences();
        for (n, why) in std::mem::take(&mut self.open) {
            let heard = self.heard.entry(n).or_default();
            match why {
                RemovedWhy::ReasonNotStated => heard.not_stated = Some(Vec::new()),
                _ => heard.lost = Some(Vec::new()),
            }
        }
        // What the check didn't mention keeps the reasons the page job declared, once their words were found.
        for (n, found) in std::mem::take(&mut self.placed) {
            self.heard.entry(n).or_insert(Heard {
                found,
                ..Heard::default()
            });
        }
        let mut changes: BTreeMap<usize, Change> = BTreeMap::new();
        let mut lost: BTreeSet<&str> = BTreeSet::new();
        let mut taken: BTreeMap<usize, RemovedWhy> = BTreeMap::new();
        for (n, heard) in &self.heard {
            let Some((why, instead)) = heard.unstated() else {
                continue;
            };
            taken.insert(*n, why);
            let ids = text::markers_in(&old[*n]).into_iter().map(|(_, id)| id);
            let change = match shortened(&old[*n], &instead) {
                Some(text) => Change {
                    becomes: Becomes::Text(text),
                    cite: ids.map(str::to_owned).collect(),
                },
                None => {
                    lost.extend(ids);
                    gone()
                }
            };
            changes.insert(*n, change);
        }
        // A reason that leaned on a marker of a removed sentence gets its own. Only the edit shows which others went
        // along; each further one cites something new, so they come to an end.
        let mut edited: Option<Edited> = None;
        loop {
            let mut cited = false;
            for (n, heard) in &self.heard {
                if edited.as_ref().is_some_and(|e| e.sentences[*n].is_none()) {
                    continue;
                }
                let cite = &mut changes.entry(*n).or_default().cite;
                for Found { place, .. } in &heard.found {
                    if lost.contains(place.id.as_str()) && !cite.contains(&place.id) {
                        cite.push(place.id.clone());
                        cited = true;
                    }
                }
            }
            if edited.is_some() && !cited {
                break;
            }
            let now = edited.insert(text::edit(&self.body, &changes));
            let along = now
                .dropped
                .iter()
                .flat_map(|(n, _)| text::markers_in(&old[*n]));
            lost.extend(along.map(|(_, id)| id));
        }
        let edited = edited.expect("the loop ends after an edit");
        self.body = edited.body;

        // Ids count up in the order a reader meets them.
        let mut ids: BTreeMap<String, String> = BTreeMap::new();
        self.body = text::map_prose(&self.body, |prose| {
            text::map_markers(prose, |id| {
                let next = (ids.len() + 1).to_string();
                Some(ids.entry(id.to_owned()).or_insert(next).clone())
            })
        });
        let renumber = |text: &str| text::map_markers(text, |id| ids.get(id).cloned());

        let mut reasons: Vec<Reason> = Vec::new();
        for (n, now) in edited.sentences.iter().enumerate() {
            let Some(now) = now else { continue };
            let found = self.heard.get(&n).map_or(&[][..], |heard| &heard.found);
            for Found { quote, place } in found {
                let Some(source) = ids.get(&place.id) else {
                    continue;
                };
                let reason = Reason {
                    text: text::plain(now),
                    source: source.clone(),
                    quote: quote.clone(),
                    comment: place.comment.clone(),
                };
                if !reasons.contains(&reason) {
                    reasons.push(reason);
                }
            }
        }
        for (along, cause) in edited.dropped {
            let why = taken.get(&cause).copied();
            taken.insert(along, why.unwrap_or(RemovedWhy::ReasonNotStated));
        }
        for (n, why) in taken {
            self.removed.push(Removed {
                sentence: renumber(&old[n]),
                instead: edited.sentences[n]
                    .as_deref()
                    .map_or_else(String::new, renumber),
                why,
            });
            let blocks = edited.blocks.iter().filter(|(_, cause)| *cause == n);
            self.removed.extend(blocks.map(|(code, _)| Removed {
                sentence: code.clone(),
                instead: String::new(),
                why,
            }));
        }

        let sources: Option<BTreeMap<String, Source>> = ids
            .iter()
            .map(|(old, new)| Some((new.clone(), self.sources.stored(old)?)))
            .collect();
        let mut gaps: Vec<String> = Vec::new();
        for gap in self.gaps.iter().map(|gap| clean(gap, 300)) {
            if !gap.is_empty() && !gaps.contains(&gap) && gaps.len() < GAPS {
                gaps.push(gap);
            }
        }
        (!text::sentences(&self.body).is_empty()).then_some(WrittenPage {
            body: self.body,
            sources: sources?,
            reasons,
            gaps,
            removed: self.removed,
        })
    }

    fn sentences(&self) -> Vec<String> {
        text::sentences(&self.body)
            .into_iter()
            .map(|s| self.body[s].to_owned())
            .collect()
    }
}

fn gone() -> Change {
    Change {
        becomes: Becomes::Gone,
        ..Change::default()
    }
}

/// What is left of `sentence` when everything `instead` leaves out is gone. `None`: nothing to keep.
fn shortened(sentence: &str, instead: &[String]) -> Option<String> {
    let row = sentence.starts_with('|');
    let accepted: Vec<String> = instead
        .iter()
        .map(|text| shorten::accept(sentence, text, row))
        .collect::<Option<_>>()?;
    let shortest = accepted.iter().min_by_key(|text| text.len())?;
    let covers = |text: &String| text == shortest || shorten::accept(text, shortest, row).is_some();
    accepted.iter().all(covers).then(|| shortest.clone())
}

/// How much two sentences have in common, markers and punctuation aside: whether they are the same, and else how many
/// words of one the other holds. `None`: neither holds the other.
fn shared_words(a: &str, b: &str) -> Option<(bool, usize)> {
    let words = |text: &str| {
        let text = text::plain(text).to_lowercase();
        let words = text
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty());
        words.collect::<Vec<_>>().join(" ")
    };
    let (a, b) = (words(a), words(b));
    let (short, long) = if a.len() < b.len() { (a, b) } else { (b, a) };
    let count = short.split(' ').count();
    let same = short == long && !short.is_empty();
    let holds = count >= 3 && format!(" {long} ").contains(&format!(" {short} "));
    (same || holds).then_some((same, count))
}

#[cfg(test)]
mod tests;
