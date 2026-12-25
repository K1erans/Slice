//! What AutoWiki offers instead of doing: a change to a page's text, a page to archive, a new page. Only a person's
//! click takes one of these into the wiki. What a person turned down is remembered with the code it rested on.

use super::{Lines, Origin, Owner, Page, PageId, Reason, Signed, Source, Text, Written};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// The one thing AutoWiki offers to do with a page. A later update revises it and never adds a second.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Proposal {
    /// The newest revision when it was made. Later ones may leave it [`stale`](Page::stale).
    pub base: u32,
    pub what: Offered,
    /// Why, in one sentence for people.
    pub reason: String,
    pub written: Written,
    /// The page's baseline before the first update behind this. The page goes back to it when the proposal can't be
    /// applied any more, so the next update looks at those changes again.
    pub before: Option<String>,
    /// Unix seconds.
    pub at: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Offered {
    Edit(Edits),
    /// Take the page out of the wiki, history kept.
    Archive,
}

/// Replacements in a page's text, and what the text rests on once they are made.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Edits {
    /// In the text's order. They don't overlap.
    pub changes: Vec<Change>,
    /// New sources, and those of the page's whose lines this changes, by id. A new id is one the page never had
    /// ([`Page::next_source`]).
    pub sources: BTreeMap<String, Source>,
    /// Every reason the changed text states, those it already had included.
    pub reasons: Vec<Reason>,
}

/// One replacement in a page's text.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Change {
    /// Appears exactly once in the text. Never empty.
    pub old: String,
    pub new: String,
    /// The pull request that led to it, when one did.
    pub pr: Option<u32>,
    /// Ids that `new` rests on, in [`Edits::sources`] or else in [`Page::sources`]. For text that only goes, the ids
    /// `old` rested on, so a removal that was turned down can be offered again when they change.
    pub sources: Vec<String>,
}

/// Something a person turned down. It isn't offered again while the code it rested on stands as it did then
/// ([`Files::still_reads`](super::files::Files::still_reads)).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rejection {
    pub what: Rejected,
    /// The sources it rested on, for archiving all of the page's. Their commit is the one the page was last checked
    /// against then, or the proposal's when that is newer, also when their lines were gone there already.
    pub cited: Vec<Source>,
    /// Why, when the person said.
    pub why: Option<String>,
    pub by: String,
    /// Unix seconds.
    pub at: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Rejected {
    Change(Change),
    Archive,
}

/// A page someone took out of the wiki. It keeps its history and can be brought back.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Archived {
    pub reason: String,
    pub by: String,
    /// Unix seconds.
    pub at: u64,
    /// [`Proposal::before`] of the offer. A page that is brought back goes back to it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
}

/// A page AutoWiki would add. It joins the pages once a person accepts it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewPage {
    /// Also the page's, once accepted. Not in its own file: the file's name says it.
    #[serde(skip)]
    pub id: PageId,
    /// Written and checked, with one revision by AutoWiki.
    pub page: Page,
    /// Why the wiki needs it, in one sentence for people.
    pub reason: String,
    /// Turned down. It stays, so the same page isn't offered again while the code it cites reads the same.
    pub declined: Option<Declined>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Declined {
    pub why: Option<String>,
    pub by: String,
    /// Unix seconds.
    pub at: u64,
}

/// A source id further than this above all smaller ones was typed by someone, and new ids don't go on from it: there may be
/// none left after it.
const ID_GAP: u64 = 1 << 32;

/// `body` with every change made. `None` when one's `old` isn't there exactly once, or two overlap: then none is.
pub fn apply(body: &str, changes: &[Change]) -> Option<String> {
    let mut places = Vec::new();
    for change in changes {
        // Looked for from the next character on, so "aa" stands twice in "aaa".
        let start = body.find(&change.old).filter(|_| !change.old.is_empty())?;
        let next = start + body[start..].chars().next()?.len_utf8();
        if body[next..].contains(&change.old) {
            return None;
        }
        places.push((start..start + change.old.len(), &change.new));
    }
    places.sort_by_key(|(range, _)| range.start);
    if places.windows(2).any(|two| two[0].0.end > two[1].0.start) {
        return None;
    }
    let mut out = String::with_capacity(body.len());
    let mut from = 0;
    for (range, new) in places {
        out.push_str(&body[from..range.start]);
        out.push_str(new);
        from = range.end;
    }
    out.push_str(&body[from..]);
    Some(out)
}

impl Page {
    /// The first id that no source of this page, pending ones included, ever had, and none of the next [`ID_GAP`] either.
    pub fn next_source(&self) -> u64 {
        let pending = self.pending().map(|edits| edits.sources.keys());
        let known = self.sources.keys().chain(pending.into_iter().flatten());
        let cited = self
            .revisions
            .iter()
            .flat_map(|r| super::text::markers_in(&r.body))
            .map(|(_, id)| id);
        let ids = known.map(String::as_str).chain(cited);
        let ids: BTreeSet<u64> = ids.filter_map(|id| id.parse().ok()).collect();
        let mut next = 1;
        for id in ids {
            if id.saturating_sub(next) > ID_GAP {
                break;
            }
            next = next.max(id.saturating_add(1));
        }
        next
    }

    /// The edits waiting for a person.
    pub fn pending(&self) -> Option<&Edits> {
        match &self.proposal.as_ref()?.what {
            Offered::Edit(edits) => Some(edits),
            Offered::Archive => None,
        }
    }

    /// The text as the pending edits would leave it. `None`: none wait, the page's text changed under them, or they would
    /// leave it as it is.
    pub fn proposed_body(&self) -> Option<String> {
        let edits = self.pending()?;
        let new = |id: &str| edits.sources.contains_key(id) && !self.sources.contains_key(id);
        // Typed since, perhaps in a revision that isn't the newest. It would come to stand for a source that its writer
        // never saw.
        let taken = self.revisions.iter().any(|r| {
            let markers = super::text::markers_in(&r.body);
            markers.iter().any(|(_, id)| new(id))
        });
        apply(self.body(), &edits.changes).filter(|body| !taken && body != self.body())
    }

    /// Someone changed the text that the pending edits replace, or typed the number of one of their new sources, so
    /// they can't be made any more.
    pub fn stale(&self) -> bool {
        self.pending().is_some() && self.proposed_body().is_none()
    }

    /// Forgets a stale proposal. The next update looks at its changes again.
    pub fn drop_stale(&mut self) -> bool {
        let stale = self.stale();
        if stale && let Some(proposal) = self.proposal.take() {
            self.baseline = proposal.before;
        }
        stale
    }

    /// Offers `proposal` in place of the one that waits, which it was made on top of. False when its edits change
    /// nothing: then none waits any more.
    pub fn propose(&mut self, proposal: Proposal) -> bool {
        let before = match self.proposal.take() {
            Some(old) => old.before,
            None => proposal.before,
        };
        let edits = match &proposal.what {
            Offered::Edit(edits) => Some(edits),
            Offered::Archive => None,
        };
        let nothing =
            edits.is_some_and(|e| apply(self.body(), &e.changes).as_deref() == Some(self.body()));
        self.proposal = (!nothing).then_some(Proposal { before, ..proposal });
        !nothing
    }

    /// AutoWiki makes `edits` without asking. False, and nothing happens, when the page is yours or they don't fit its
    /// text: that takes a [`Proposal`].
    pub fn revise(&mut self, edits: Edits, summary: &str, by: Signed, written: Written) -> bool {
        let Some(body) =
            apply(self.body(), &edits.changes).filter(|_| self.owner() == Owner::AutoWiki)
        else {
            return false;
        };
        let text = Text {
            title: self.title().to_owned(),
            body,
            summary: summary.to_owned(),
        };
        self.push(text, by, Origin::AutoWiki(written));
        self.rest_on(edits);
        true
    }

    /// A person accepts `seen`, the proposal they were shown. False, and nothing happens, when that isn't the pending
    /// one (any more) or it is stale.
    pub fn accept(&mut self, seen: &Proposal, by: Signed) -> bool {
        if self.proposal.as_ref() != Some(seen) {
            return false;
        }
        match &seen.what {
            Offered::Edit(edits) => {
                let Some(body) = self.proposed_body() else {
                    return false;
                };
                let text = Text {
                    title: self.title().to_owned(),
                    body,
                    summary: seen.reason.clone(),
                };
                self.push(text, by, Origin::Accepted(seen.written.clone()));
                self.rest_on(edits.clone());
            }
            Offered::Archive => {
                self.archived = Some(Archived {
                    reason: seen.reason.clone(),
                    by: by.name,
                    at: by.at,
                    before: seen.before.clone(),
                });
            }
        }
        self.proposal = None;
        true
    }

    /// A person saves `text`, which they made from `seen`'s edits. It is their text now, resting on the same sources.
    /// False, and nothing happens, when `seen` isn't pending (any more).
    pub fn accept_edited(&mut self, seen: &Proposal, text: Text, by: Signed) -> bool {
        let Offered::Edit(edits) = &seen.what else {
            return false;
        };
        if self.proposal.as_ref() != Some(seen) {
            return false;
        }
        self.push(text, by, Origin::Person);
        self.rest_on(edits.clone());
        self.proposal = None;
        true
    }

    /// A person turns `seen` down. False, and nothing happens, when that isn't the pending one (any more).
    pub fn reject(&mut self, seen: &Proposal, why: Option<String>, by: &str, at: u64) -> bool {
        if self.proposal.as_ref() != Some(seen) {
            return false;
        }
        self.proposal = None;
        let stand = self.lines_at.as_ref().or(self.baseline.as_ref());
        let checked = stand.unwrap_or(&seen.written.commit);
        let turned_down = |what, cited: Vec<&Source>| Rejection {
            what,
            cited: cited.into_iter().map(|s| s.as_of(checked)).collect(),
            why: why.clone(),
            by: by.to_owned(),
            at,
        };
        match &seen.what {
            Offered::Edit(edits) => {
                for change in &edits.changes {
                    let source = |id| edits.sources.get(id).or_else(|| self.sources.get(id));
                    let cited = change.sources.iter().filter_map(source).collect();
                    self.rejected
                        .push(turned_down(Rejected::Change(change.clone()), cited));
                }
            }
            Offered::Archive => {
                let cited = self.sources.values().collect();
                self.rejected.push(turned_down(Rejected::Archive, cited));
            }
        }
        true
    }

    /// Brings an archived page back as it was. Its baseline is the one from before the merge that got it archived, so the
    /// next update looks at that merge again.
    pub fn unarchive(&mut self) -> bool {
        let Some(archived) = self.archived.take() else {
            return false;
        };
        self.baseline = archived.before.or(self.baseline.take());
        true
    }

    /// An update is done with this page at `commit`: its baseline moves there, and its sources and comments point at
    /// their lines there. The text, and whose it is, stay as they are.
    ///
    /// A source that the pending edits hold too is anchored as they have it. The page's own copy moves along.
    pub fn settle(&mut self, commit: &str, now_at: Anchors) {
        self.baseline = Some(commit.to_owned());
        self.lines_at = None;
        let mut pending = match &mut self.proposal {
            Some(Proposal {
                what: Offered::Edit(edits),
                ..
            }) => Some(edits),
            _ => None,
        };
        for (id, source) in now_at.sources {
            let waiting = pending.as_mut().and_then(|e| e.sources.get_mut(&id));
            if let Some(own) = self.sources.get_mut(&id) {
                *own = match &waiting {
                    Some(wide) => own.along(wide, &source),
                    None => source.clone(),
                };
            }
            if let Some(waiting) = waiting {
                *waiting = source;
            }
        }
        let known = self.reasons.iter_mut();
        for reason in known.chain(pending.into_iter().flat_map(|e| &mut e.reasons)) {
            let same = |r: &&Reason| {
                (&r.text, &r.source, &r.quote) == (&reason.text, &reason.source, &reason.quote)
            };
            if let Some(now) = now_at.reasons.iter().find(same) {
                reason.comment.clone_from(&now.comment);
            }
        }
    }

    fn rest_on(&mut self, edits: Edits) {
        self.sources.extend(edits.sources);
        self.reasons = edits.reasons;
    }
}

/// Where a page's sources and its reasons' comments stand at a newer commit. Lines that are gone stay as they were, at
/// their old commit.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Anchors {
    /// By id, those that moved or changed.
    pub sources: BTreeMap<String, Source>,
    pub reasons: Vec<Reason>,
}

impl Source {
    /// The lines of a file it names.
    pub fn lines(&self) -> Option<&Lines> {
        match self {
            Source::Code(lines) | Source::Document(lines) => Some(lines),
            Source::PullRequest { .. } | Source::Commit { .. } | Source::Note(_) => None,
        }
    }

    /// It with `change` made to its lines, when it has any.
    fn with_lines(&self, change: impl FnOnce(&mut Lines)) -> Source {
        let mut source = self.clone();
        if let Source::Code(lines) | Source::Document(lines) = &mut source {
            change(lines);
        }
        source
    }

    /// The same lines, said of `commit`.
    fn as_of(&self, commit: &str) -> Source {
        self.with_lines(|lines| lines.commit = commit.to_owned())
    }

    /// Whether both name the same thing, and the same text when they are lines. The commit they were read at may differ.
    pub fn same_as(&self, other: &Source) -> bool {
        other
            .lines()
            .map_or(self == other, |lines| self.as_of(&lines.commit) == *other)
    }

    /// Where these lines stand when `wide`, the same source with more lines around them, stands at `now`. When `wide`
    /// reads differently there, nothing tells which of its lines these were, so they become all of them.
    fn along(&self, wide: &Source, now: &Source) -> Source {
        let (Some(own), Some(was), Some(at)) = (self.lines(), wide.lines(), now.lines()) else {
            return now.clone();
        };
        let within = own.path == was.path && was.start <= own.start && own.end <= was.end;
        if !within || was.hash != at.hash {
            return now.clone();
        }
        self.with_lines(|lines| {
            lines.path.clone_from(&at.path);
            lines.commit.clone_from(&at.commit);
            lines.start = at.start + (own.start - was.start);
            lines.end = at.start + (own.end - was.start);
        })
    }
}

/// The most unanswered questions AutoWiki keeps waiting at once.
pub const MAX_WAITING_QUESTIONS: usize = 3;

/// Lifecycle of a question AutoWiki asked a person. Answered and skipped ones stay remembered so the same PR or
/// question is never asked again.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuestionState {
    Waiting,
    Answered { at: u64 },
    Skipped { at: u64 },
}

/// A question AutoWiki asked a person because something important is missing or a PR contradicts a project note.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenQuestion {
    pub id: PageId,
    /// The pull request that raised it, if any. At most one question per pull request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pr: Option<u32>,
    pub question: String,
    /// The page it relates to, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page: Option<PageId>,
    pub at: u64,
    pub state: QuestionState,
}

impl OpenQuestion {
    pub fn waiting(&self) -> bool {
        self.state == QuestionState::Waiting
    }
}

/// A question the judge job wants to ask a person.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AskedQuestion {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pr: Option<u32>,
    pub question: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page: Option<PageId>,
}

/// Normalized wording for comparing questions regardless of punctuation or case.
pub fn question_key(text: &str) -> String {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// Merges newly asked questions into `existing`, enforcing:
/// - at most [`MAX_WAITING_QUESTIONS`] waiting questions at a time
/// - at most one question per pull request (across waiting, answered and skipped)
/// - no duplicate wording (across waiting, answered and skipped)
///
/// Returns how many new waiting questions were added.
pub fn merge_asked(
    existing: &mut Vec<OpenQuestion>,
    asked: Vec<AskedQuestion>,
    mut new_id: impl FnMut() -> PageId,
    now: u64,
) -> usize {
    let mut waiting = existing.iter().filter(|q| q.waiting()).count();
    let mut added = 0;
    for one in asked {
        if waiting >= MAX_WAITING_QUESTIONS {
            break;
        }
        let text = one.question.split_whitespace().collect::<Vec<_>>().join(" ");
        let key = question_key(&text);
        if key.is_empty() {
            continue;
        }
        if let Some(pr) = one.pr
            && existing.iter().any(|q| q.pr == Some(pr))
        {
            continue;
        }
        if existing.iter().any(|q| question_key(&q.question) == key) {
            continue;
        }
        existing.push(OpenQuestion {
            id: new_id(),
            pr: one.pr,
            question: text,
            page: one.page,
            at: now,
            state: QuestionState::Waiting,
        });
        waiting += 1;
        added += 1;
    }
    added
}
