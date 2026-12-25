//! The judge job's answer. It is untrusted: text is cleaned and capped, and only pages and groups that exist count.

use super::find::Found;
use super::{Check, JudgeRequest, PlannedPage};
use crate::job::clean;
use crate::wiki::plan::{Planned, Runner};
use crate::wiki::proposal::{AskedQuestion, question_key};
use crate::wiki::{GROUPS, NEW_GROUP, PageId, breaks_links, link_name};
use serde::Deserialize;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};

const REASON_MAX: usize = 400;
const EVIDENCE_MAX: usize = 1500;
const TITLE_MAX: usize = 60;
const QUESTION_MAX: usize = 300;
const QUESTION_LIMIT: usize = 6;
/// The most new pages one update offers.
const CREATE_LIMIT: usize = 5;
/// The most files a new page's writer is told to open first.
const START_LIMIT: usize = 8;

/// A usable entry about a page.
#[derive(Debug)]
pub struct Said {
    pub check: Check,
    pub reason: String,
    pub evidence: String,
}

#[derive(Deserialize)]
struct Entry {
    page: String,
    check: Check,
    reason: String,
    #[serde(default)]
    evidence: String,
}

#[derive(Deserialize)]
struct New {
    title: String,
    #[serde(default)]
    group: String,
    questions: Vec<String>,
    reason: String,
}

#[derive(Deserialize)]
struct AskedIn {
    #[serde(default)]
    pr: u32,
    question: String,
    #[serde(default)]
    page: String,
}

/// The usable entries, one a page: of two about the same page, the one that asks for more. One without a reason, or a
/// change without evidence, is as good as none.
pub fn checks(answer: &Value, found: &Found) -> BTreeMap<PageId, Said> {
    let pages = &found.request.pages;
    let mut out: BTreeMap<PageId, Said> = BTreeMap::new();
    for entry in entries::<Entry>(answer, "pages") {
        let name = entry.page.trim().trim_matches('`');
        let at = pages
            .iter()
            .position(|page| page.id.to_string() == name)
            .or_else(|| {
                let same = |title: &str| link_name(title) == link_name(name);
                pages.iter().position(|page| same(&page.title))
            });
        let Some(at) = at.filter(|at| found.checks[*at].check != Check::Lost) else {
            continue;
        };
        let reason = clean(&entry.reason, REASON_MAX);
        let mut evidence = clean(&entry.evidence, EVIDENCE_MAX);
        let check = match entry.check {
            Check::Lost => continue,
            Check::Archive if !found.may_archive(at) => {
                if evidence.is_empty() {
                    evidence.clone_from(&reason);
                }
                Check::Change
            }
            check => check,
        };
        if check == Check::NoChange {
            evidence.clear();
        }
        if reason.is_empty() || (check == Check::Change && evidence.is_empty()) {
            continue;
        }
        let page = pages[at].id;
        let weaker = |said: &Said| strength(said.check) < strength(check);
        if out.get(&page).is_none_or(weaker) {
            let said = Said {
                check,
                reason,
                evidence,
            };
            out.insert(page, said);
        }
    }
    out
}

fn strength(check: Check) -> u8 {
    match check {
        Check::Lost | Check::NoChange => 0,
        Check::Change => 1,
        Check::Archive => 2,
    }
}

/// The pages to add: no title the wiki has or had, and none like a page people turned down.
pub fn create(answer: &Value, found: &Found) -> Vec<PlannedPage> {
    let request = found.request;
    let titles = request.pages.iter().map(|page| &page.title);
    let mut taken: HashSet<String> = titles
        .chain(&request.archived)
        .map(|title| link_name(title))
        .collect();
    taken.extend(found.declined.iter().map(|page| link_name(&page.title)));
    let declined: HashSet<String> = found
        .declined
        .iter()
        .flat_map(|page| &page.questions)
        .map(|question| words(question))
        .collect();
    let mut out = Vec::new();
    for new in entries::<New>(answer, "create") {
        let title = clean(&new.title, TITLE_MAX);
        let reason = clean(&new.reason, REASON_MAX);
        let mut seen = HashSet::new();
        let questions: Vec<String> = new
            .questions
            .iter()
            .map(|question| clean(question, QUESTION_MAX))
            .filter(|question| !words(question).is_empty() && seen.insert(words(question)))
            .take(QUESTION_LIMIT)
            .collect();
        let name = link_name(&title);
        if name.is_empty()
            || breaks_links(&title)
            || reason.is_empty()
            || questions.is_empty()
            || questions.iter().any(|q| declined.contains(&words(q)))
            || !taken.insert(name)
        {
            continue;
        }
        out.push(PlannedPage {
            plan: Planned {
                default: None,
                title,
                group: group(&new.group, request),
                questions,
                start_from: start_from(found),
            },
            reason,
        });
        if out.len() == CREATE_LIMIT {
            break;
        }
    }
    out
}

/// The wiki's group of that name, else the one for pages without a group.
fn group(name: &str, request: &JudgeRequest) -> String {
    let name = clean(name, usize::MAX).to_lowercase();
    let own = request.pages.iter().map(|page| page.group.as_str());
    let known = GROUPS.into_iter().chain(own);
    let mut same = known.filter(|group| group.to_lowercase() == name);
    same.next().unwrap_or(NEW_GROUP).to_owned()
}

/// The new code that no page is about yet. Tests say little about what something is.
fn start_from(found: &Found) -> Vec<String> {
    let files = found.uncovered.iter();
    files
        .filter(|path| !path.to_lowercase().contains("test") && found.after.has(path))
        .take(START_LIMIT)
        .cloned()
        .collect()
}

/// A question without its case and punctuation.
fn words(question: &str) -> String {
    let words = question.split(|c: char| !c.is_alphanumeric());
    let words: Vec<&str> = words.filter(|word| !word.is_empty()).collect();
    words.join(" ").to_lowercase()
}

/// Questions to ask a person: at most one per merged pull request, skipping any already asked.
pub fn questions(answer: &Value, found: &Found) -> Vec<AskedQuestion> {
    let request = found.request;
    let valid_prs: HashSet<u32> = request.merged.prs.iter().map(|p| p.number).collect();
    let mut seen_prs: HashSet<u32> = request.asked.iter().filter_map(|q| q.pr).collect();
    let mut seen_unattributed = false;
    let mut seen_text: HashSet<String> = request
        .asked
        .iter()
        .map(|q| question_key(&q.question))
        .collect();
    let mut out = Vec::new();
    for one in entries::<AskedIn>(answer, "questions") {
        let question = clean(&one.question, QUESTION_MAX);
        let key = question_key(&question);
        if key.is_empty() {
            continue;
        }
        let pr = if one.pr > 0 {
            if !valid_prs.contains(&one.pr) || seen_prs.contains(&one.pr) {
                continue;
            }
            Some(one.pr)
        } else if valid_prs.is_empty() {
            if seen_unattributed {
                continue;
            }
            None
        } else {
            // Pull requests merged in this update, so every question must name one of them.
            continue;
        };
        if !seen_text.insert(key) {
            continue;
        }
        if let Some(n) = pr {
            seen_prs.insert(n);
        } else {
            seen_unattributed = true;
        }
        let name = one.page.trim().trim_matches('`');
        let page = (!name.is_empty())
            .then(|| {
                request
                    .pages
                    .iter()
                    .find(|p| p.id.to_string() == name || link_name(&p.title) == link_name(name))
                    .map(|p| p.id)
            })
            .flatten();
        out.push(AskedQuestion { pr, question, page });
        if out.len() >= crate::wiki::MAX_WAITING_QUESTIONS {
            break;
        }
    }
    out
}

/// For a page that no answer had a usable entry about.
pub fn left_out(runner: &Runner) -> Said {
    Said {
        check: Check::Change,
        reason: format!(
            "{} was asked twice and didn't say whether this page needs a change, so all of it gets checked.",
            runner.harness.name()
        ),
        evidence: String::new(),
    }
}

/// The items of the array `key` that have the right shape.
fn entries<'a, T: Deserialize<'a>>(answer: &'a Value, key: &str) -> impl Iterator<Item = T> {
    let items = answer.get(key).and_then(Value::as_array);
    items
        .into_iter()
        .flatten()
        .filter_map(|item| T::deserialize(item).ok())
}
