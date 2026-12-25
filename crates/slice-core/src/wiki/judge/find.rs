//! What code finds before the judge job: each page compared from its own baseline.

use super::reply::Said;
use super::{Check, DeclinedPage, JudgeRequest, PageCheck, PageText, Why};
use crate::wiki::affected::{Affected, Between, Texts, affected, sources, uncovered};
use crate::wiki::changes::Changes;
use crate::wiki::copy::CleanCopy;
use crate::wiki::files::Files;
use crate::wiki::proposal::Anchors;
use crate::wiki::write::lines_hash;
use crate::wiki::{Lines, PageId, Source};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};

pub struct Found<'a> {
    pub request: &'a JudgeRequest,
    pub after: Cached,
    /// The setup's `skip` globs that a rule can keep the jobs from reading.
    pub unread: Vec<String>,
    /// One for every page, in the request's order. A listed one says "no change" until the job has answered.
    pub checks: Vec<PageCheck>,
    /// From the oldest baseline, for the prompt. `None`: no page's baseline is there, or only ignored files changed.
    pub changes: Option<Changes>,
    /// Changed files that no page cites.
    pub uncovered: Vec<String>,
    /// The pages people turned down, while the code they cited reads the same.
    pub declined: Vec<&'a DeclinedPage>,
}

/// The changes from one baseline, and the files there.
struct Since {
    changes: Changes,
    before: Cached,
}

impl Since {
    /// From commit `from` to the copy's.
    fn new(request: &JudgeRequest, from: &str) -> Result<Since, String> {
        let CleanCopy { root, commit, .. } = &request.copy;
        Ok(Since {
            changes: Changes::between(root, from, commit, &request.skip)
                .map_err(|_| "Slice can't tell what changed in the repository.")?,
            before: Cached::at(request, from)?,
        })
    }

    fn until<'a>(&'a self, request: &'a JudgeRequest, after: &'a Cached) -> Between<'a> {
        Between {
            before: &self.before,
            after,
            changes: &self.changes,
            commit: &request.copy.commit,
        }
    }
}

impl<'a> Found<'a> {
    pub fn new(request: &'a JudgeRequest) -> Result<Found<'a>, String> {
        let root = &request.copy.root;
        let after = Cached::at(request, &request.copy.commit)?;
        let mut baselines: BTreeMap<&str, Option<Since>> = BTreeMap::new();
        for page in &request.pages {
            let baseline = page.baseline.as_str();
            if baselines.contains_key(baseline) {
                continue;
            }
            let since = match Changes::has(root, baseline) {
                false => None,
                true => Some(Since::new(request, baseline)?),
            };
            baselines.insert(baseline, since);
        }
        let nothing = baselines
            .values()
            .flatten()
            .all(|since| since.changes.only_ignored());
        let checks = request.pages.iter().map(|page| {
            let since = baselines[page.baseline.as_str()].as_ref();
            let Affected { why, anchors } = match since.filter(|_| !nothing) {
                Some(since) => affected(page, &since.until(request, &after), &request.archived),
                None => Affected::default(),
            };
            PageCheck {
                page: page.id,
                listed: why,
                check: match since {
                    Some(_) => Check::NoChange,
                    None => Check::Lost,
                },
                reason: String::new(),
                evidence: String::new(),
                anchors,
            }
        });
        let mut checks: Vec<PageCheck> = checks.collect();
        for (page, check) in request.pages.iter().zip(&mut checks) {
            if let Some(since) = &baselines[page.baseline.as_str()] {
                let later = later_lines(request, page, &since.before, &after)?;
                check.anchors.sources.extend(later.anchors.sources);
                check.anchors.reasons.extend(later.anchors.reasons);
                for why in later.why {
                    if let Why::LinesChanged(path) = &why {
                        let less = Why::FileChanged(path.clone());
                        check.listed.retain(|known| *known != less);
                    }
                    if !check.listed.contains(&why) {
                        check.listed.push(why);
                    }
                }
            }
        }
        let oldest = baselines
            .into_iter()
            .filter_map(|(baseline, since)| Some((baseline, since?.changes)))
            .max_by_key(|(baseline, changes)| {
                (*baseline == request.merged.from, changes.files.len())
            });
        let changes = oldest.map(|(_, changes)| changes).filter(|_| !nothing);
        let declined = request.declined.iter();
        let declined = declined.filter(|page| after.files.still_reads(&page.cited));
        Ok(Found {
            declined: declined.collect(),
            request,
            unread: after.files.sparing_folders(&request.skip),
            after,
            checks,
            uncovered: changes
                .as_ref()
                .map_or_else(Vec::new, |changes| uncovered(&request.pages, changes)),
            changes,
        })
    }

    /// There is nothing to ask a job about.
    pub fn nothing(&self) -> bool {
        self.uncovered.is_empty() && self.checks.iter().all(|check| check.listed.is_empty())
    }

    /// The listed pages that `said` has nothing about.
    pub fn unanswered(&self, said: &BTreeMap<PageId, Said>) -> Vec<PageId> {
        let listed = self.checks.iter().filter(|check| !check.listed.is_empty());
        listed
            .map(|check| check.page)
            .filter(|page| !said.contains_key(page))
            .collect()
    }

    /// Whether page `at` may be offered for archiving: what it is about must be gone, going by what it cites or names,
    /// and nobody may have turned that down over the same code.
    pub fn may_archive(&self, at: usize) -> bool {
        let page = &self.request.pages[at];
        let PageCheck {
            listed, anchors, ..
        } = &self.checks[at];
        let names = listed
            .iter()
            .any(|why| matches!(why, Why::FileGone(_) | Why::TermGone(_)));
        let mut files = sources(page)
            .into_iter()
            .map(|(id, source)| anchors.sources.get(id).unwrap_or(source))
            .filter_map(|source| Some(self.after.has(&source.lines()?.path)))
            .peekable();
        let all_gone = files.peek().is_some() && files.all(|there| !there);
        let kept =
            |(id, cited): &(PageId, Vec<_>)| *id == page.id && self.after.files.still_reads(cited);
        (names || all_gone) && !self.request.keep.iter().any(kept)
    }

    /// Takes in what the job said about the pages.
    pub fn take(&mut self, mut said: BTreeMap<PageId, Said>) {
        for check in &mut self.checks {
            let Some(said) = said.remove(&check.page) else {
                continue;
            };
            if check.listed.is_empty() {
                check.listed.push(Why::Added);
            }
            check.check = said.check;
            check.reason = said.reason;
            check.evidence = said.evidence;
        }
    }

    pub fn anchors(&self, page: PageId) -> Option<&Anchors> {
        let check = self.checks.iter().find(|check| check.page == page)?;
        Some(&check.anchors)
    }
}

/// Where the lines of `page` stand now that were read at a later commit than its baseline, whose files `before` holds:
/// someone saved the page while an update ran. Lines that read differently get no place, but list the page: from its
/// baseline the file may look as if nothing happened, when a change was taken back.
fn later_lines(
    request: &JudgeRequest,
    page: &PageText,
    before: &Cached,
    after: &Cached,
) -> Result<Affected, String> {
    let lost = |lines: &&Lines| {
        lines.commit != page.baseline && !before.reads(lines) && !after.reads(lines)
    };
    let lines = page.sources.values().filter_map(Source::lines);
    let comments = page.reasons.iter().filter_map(|r| r.comment.as_ref());
    let lost: Vec<&Lines> = lines.chain(comments).filter(lost).collect();
    let root = &request.copy.root;
    let commits: BTreeSet<&str> = lost.iter().map(|lines| lines.commit.as_str()).collect();
    let mut out = Affected::default();
    for from in commits.into_iter().filter(|from| Changes::has(root, from)) {
        let since = Since::new(request, from)?;
        let from_there = |lines: Option<&Lines>| {
            lines.is_some_and(|lines| lines.commit == from && lost.contains(&lines))
        };
        let mut part = page.clone();
        part.sources.retain(|_, source| from_there(source.lines()));
        part.reasons
            .retain(|reason| from_there(reason.comment.as_ref()));
        let Affected { why, anchors: now } = affected(&part, &since.until(request, after), &[]);
        let gone = |why: &Why| matches!(why, Why::LinesChanged(_) | Why::FileGone(_));
        out.why.extend(why.into_iter().filter(gone));
        let same = |now: Option<&Lines>| {
            now.is_some_and(|now| lost.iter().any(|lines| lines.hash == now.hash))
        };
        let sources = now.sources.into_iter();
        out.anchors
            .sources
            .extend(sources.filter(|(_, source)| same(source.lines())));
        let reasons = now.reasons.into_iter();
        out.anchors
            .reasons
            .extend(reasons.filter(|reason| same(reason.comment.as_ref())));
    }
    Ok(out)
}

/// The files of one commit, each read and searched once for all pages.
pub struct Cached {
    pub files: Files,
    texts: RefCell<HashMap<String, Option<String>>>,
    mentions: RefCell<HashMap<String, bool>>,
}

impl Cached {
    fn at(request: &JudgeRequest, commit: &str) -> Result<Cached, String> {
        let files = Files::at(&request.copy.root, commit)
            .map_err(|_| "Slice can't read its copy of the repository.")?;
        Ok(Cached {
            files,
            texts: RefCell::default(),
            mentions: RefCell::default(),
        })
    }

    /// Whether `lines` stand at their place here, as they did at their commit.
    pub fn reads(&self, lines: &Lines) -> bool {
        let text = self.text(&lines.path).unwrap_or_default();
        let count = (lines.end.saturating_sub(lines.start) as usize).saturating_add(1);
        let cited = text.lines().skip((lines.start as usize).saturating_sub(1));
        let cited: Vec<&str> = cited.take(count).collect();
        lines_hash(&cited.join("\n")) == lines.hash
    }

    pub fn has(&self, path: &str) -> bool {
        let paths = self.files.paths();
        paths.binary_search_by(|p| p.as_str().cmp(path)).is_ok()
    }
}

impl Texts for Cached {
    fn text(&self, path: &str) -> Option<String> {
        let mut texts = self.texts.borrow_mut();
        let read = || Texts::text(&self.files, path);
        texts.entry(path.to_owned()).or_insert_with(read).clone()
    }

    fn mentions(&self, words: &str) -> bool {
        let mut mentions = self.mentions.borrow_mut();
        let look = || Texts::mentions(&self.files, words);
        *mentions.entry(words.to_owned()).or_insert_with(look)
    }
}
