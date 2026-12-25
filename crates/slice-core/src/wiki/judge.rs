//! Judging a merge: code finds the pages it could affect ([`super::affected`]), then one AI job gives each of them a
//! page check and a reason. The job sees every page's title and questions, so it can add a page that code missed.

mod find;
mod prompt;
mod reply;

use super::affected::links;
use super::ask;
use super::copy::CleanCopy;
use super::merged::Merged;
use super::plan::{JobKind, RunJob, Runner, Worked};
use super::proposal::{Anchors, AskedQuestion, Rejected};
use super::setup::Note;
use super::{Page, PageId, Reason, Source, link_name};
use crate::job::{JobError, JobErrorKind};
use find::Found;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;

/// A page as an update sees it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageText {
    pub id: PageId,
    pub title: String,
    pub group: String,
    /// In words.
    pub questions: Vec<String>,
    /// With its pending edits made: they are what the next change goes on from.
    pub body: String,
    /// The pending edits' sources among them.
    pub sources: BTreeMap<String, Source>,
    /// Those of `body`.
    pub reasons: Vec<Reason>,
    /// The archived pages it links to although someone turned down taking the link out.
    pub kept_links: Vec<String>,
    /// The commit it was last checked against.
    pub baseline: String,
}

impl PageText {
    /// `page` of the wiki's `pages`, without a stale proposal. One without a baseline, made by hand, was last right at
    /// `processed`.
    pub fn of(page: &Page, pages: &[Page], processed: &str) -> PageText {
        let pending = page.pending();
        let mut sources = page.sources.clone();
        sources.extend(pending.map(|e| e.sources.clone()).unwrap_or_default());
        PageText {
            id: page.id,
            title: page.title().to_owned(),
            group: page.group.clone(),
            questions: page.questions.iter().flat_map(|q| q.words()).collect(),
            body: page
                .proposed_body()
                .unwrap_or_else(|| page.body().to_owned()),
            sources,
            reasons: pending.map_or(&page.reasons, |e| &e.reasons).clone(),
            kept_links: kept_links(page, pages),
            baseline: page.baseline.as_deref().unwrap_or(processed).to_owned(),
        }
    }
}

/// Only links that led nowhere when the person answered. What they said of a text that left out a link to a page still
/// there, as a rebuild's may, says nothing about the link once that page is archived.
fn kept_links(page: &Page, pages: &[Page]) -> Vec<String> {
    let refused = page.rejected.iter().filter_map(|r| match &r.what {
        Rejected::Change(change) => Some((change, r.at)),
        Rejected::Archive => None,
    });
    let archived = |name: &str, by: u64| {
        let mut same = pages
            .iter()
            .filter(|page| link_name(page.title()) == link_name(name));
        same.any(|page| page.archived.as_ref().is_some_and(|a| a.at <= by))
    };
    let gone = refused.flat_map(|(change, at)| {
        let left = links(&change.new);
        let old = links(&change.old).into_iter();
        old.filter(move |name| !left.contains(name) && archived(name, at))
    });
    gone.map(str::to_owned).collect()
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JudgeRequest {
    /// At the commit the wiki is brought up to.
    pub copy: CleanCopy,
    pub runner: Runner,
    /// Every page of the wiki. Each is compared from its own baseline.
    pub pages: Vec<PageText>,
    /// Titles of the archived pages.
    pub archived: Vec<String>,
    /// New pages that aren't to be asked for: a person turned them down or will answer, or the update adds them anyway.
    pub declined: Vec<DeclinedPage>,
    /// Pages a person refused to archive, each with what it cited then. While that reads the same, it isn't offered
    /// again.
    pub keep: Vec<(PageId, Vec<Source>)>,
    /// From the oldest baseline to the copy's commit.
    pub merged: Merged,
    /// Globs of paths AutoWiki ignores.
    pub skip: Vec<String>,
    /// Standing instructions from the setup.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub instructions: Vec<String>,
    /// Project notes from the setup.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<Note>,
    /// Questions already asked (waiting, answered or skipped) so the judge never repeats them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub asked: Vec<AskedQuestion>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeclinedPage {
    pub title: String,
    pub questions: Vec<String>,
    /// What it cited, if it was written. While that reads the same
    /// ([`Files::still_reads`](super::files::Files::still_reads)), no page like it is offered.
    pub cited: Vec<Source>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Judged {
    /// One for every page of the request, in its order.
    pub pages: Vec<PageCheck>,
    /// Pages the wiki should get. Always proposals.
    pub create: Vec<PlannedPage>,
    /// Questions to ask a person (at most one per PR): missing reasons or a PR contradicting a project note.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub questions: Vec<AskedQuestion>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageCheck {
    pub page: PageId,
    /// Why it was looked at. Empty: nothing the changes touch is on it, and no job judged it.
    pub listed: Vec<Why>,
    pub check: Check,
    /// One plain sentence for the update log. Empty for a page that wasn't listed.
    pub reason: String,
    /// The words on the page that are wrong now, or what is missing and from where.
    pub evidence: String,
    /// Where its lines stand at the copy's commit.
    pub anchors: Anchors,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Check {
    /// It reads true and complete, or nothing it rests on changed.
    NoChange,
    Change,
    /// What it is about is gone.
    Archive,
    /// Its baseline isn't in the repository any more (rewritten history), so nothing can be compared.
    Lost,
}

/// Why a page was looked at.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Why {
    /// It cites lines of this file that read differently now.
    LinesChanged(String),
    /// It cites this file, which changed elsewhere.
    FileChanged(String),
    /// It cites this file, which is gone.
    FileGone(String),
    /// It takes a reason from a comment in this file, and the code around that comment changed.
    CommentCode(String),
    /// It names this, and nothing in the repository does any more.
    TermGone(String),
    /// It links to this page, which is archived.
    PageArchived(String),
    /// Code found nothing; the job added it.
    Added,
}

/// "cites changed lines of `src/config/ledger.ts`": goes on from "This page".
impl fmt::Display for Why {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Why::LinesChanged(path) => write!(f, "cites changed lines of `{path}`"),
            Why::FileChanged(path) => write!(f, "cites `{path}`, which changed elsewhere"),
            Why::FileGone(path) => write!(f, "cites `{path}`, which is gone"),
            Why::CommentCode(path) => {
                write!(
                    f,
                    "takes a reason from a comment in `{path}`, and the code around it changed"
                )
            }
            Why::TermGone(term) => write!(f, "names `{term}`, which is gone"),
            Why::PageArchived(title) => write!(f, "links to {title}, which is archived"),
            Why::Added => write!(f, "answers a question that this affects"),
        }
    }
}

/// A page the wiki should get.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlannedPage {
    /// Ready for the page job: a free title, one of the wiki's groups, at least one question.
    pub plan: super::plan::Planned,
    pub reason: String,
}

/// Finds and judges. No job runs when nothing could be affected: only ignored files changed, or no page is listed and
/// every changed file is covered.
///
/// A listed page that the answer leaves out, or gives no reason for, is asked about once more, on its own. One that is
/// still missing counts as a change, so its edit job looks: a page is never taken for right because nobody did, and it
/// never keeps the others from their update.
pub fn judge(run: &mut RunJob, request: &JudgeRequest) -> Worked<Judged> {
    let mut found = match Found::new(request) {
        Ok(found) => found,
        Err(message) => {
            return Worked {
                result: Err(JobError {
                    kind: JobErrorKind::Failed,
                    message,
                }),
                jobs: Vec::new(),
            };
        }
    };
    let mut jobs = Vec::new();
    let result = checked(run, &mut found, &mut jobs).map(|(create, questions)| Judged {
        pages: found.checks,
        create,
        questions,
    });
    Worked { result, jobs }
}

/// Fills in the checks of the pages `found`, and returns the pages to create and questions to ask.
fn checked(
    run: &mut RunJob,
    found: &mut Found,
    jobs: &mut Vec<super::plan::JobUse>,
) -> Result<(Vec<PlannedPage>, Vec<AskedQuestion>), JobError> {
    if found.nothing() {
        return Ok((Vec::new(), Vec::new()));
    }
    let mut ask = |prompt: Result<String, String>| {
        let prompt = prompt.map_err(|message| JobError {
            kind: JobErrorKind::Failed,
            message,
        })?;
        let request = found.request;
        let schema = serde_json::from_str(prompt::SCHEMA).expect("the schema is JSON");
        let job = ask::job(
            &request.runner,
            &request.copy,
            found.unread.clone(),
            prompt,
            schema,
        );
        let worked = ask::ask(run, JobKind::Judge, &job, |answer| {
            answer["pages"].is_array().then(|| answer.clone())
        });
        jobs.extend(worked.jobs);
        worked.result
    };
    let first = ask(prompt::all(found))?;
    let mut said = reply::checks(&first, found);
    let missing = found.unanswered(&said);
    if !missing.is_empty() {
        let mut again = match ask(prompt::again(found, &missing)) {
            Ok(again) => reply::checks(&again, found),
            Err(e) if e.kind == JobErrorKind::InvalidOutput => BTreeMap::new(),
            Err(e) => return Err(e),
        };
        for page in missing {
            let left_out = || reply::left_out(&found.request.runner);
            said.insert(page, again.remove(&page).unwrap_or_else(left_out));
        }
    }
    let create = reply::create(&first, found);
    let questions = reply::questions(&first, found);
    found.take(said);
    Ok((create, questions))
}

#[cfg(all(test, unix))]
mod tests;
