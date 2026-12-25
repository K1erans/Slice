//! The thread behind an update. It saves each page as it goes and never waits for the interface, so it also finishes
//! while another repository is open.
//!
//! Its record is on disk before the first AI job, and what the judge said before the first page changes. So whatever
//! ends it, the next start finds what is left ([`Go::On`]), and nothing is lost: every page keeps its own baseline, and
//! `wiki.json` moves last.

mod prepare;

use super::land::{EDITED, Landing};
use super::schedule::Moment;
use super::state::touching;
use super::{Merges, Stage};
use crate::autowiki::first::run::{
    Held, Machine, SharedCopy, Stops, autowiki, failure, lock, not_saved, why, written_page,
};
use crate::autowiki::record::{Created, Outcome, PageUpdate, UpdateRecord};
use crate::autowiki::store::Attempt;
use crate::autowiki::{Processed, Refusal, RunFile, Saved, Store, new_id, now};
use crate::github::merged::Since;
use crate::slots::{MAX_RUNNING, Slots};
use slice_core::job::{JobError, JobErrorKind};
use slice_core::wiki::copy::CleanCopy;
use slice_core::wiki::judge::{
    Check, DeclinedPage, JudgeRequest, Judged, PageCheck, PageText, PlannedPage,
};
use slice_core::wiki::merged::Merged;
use slice_core::wiki::plan::{Planned, Runner, Worked};
use slice_core::wiki::revise::ReviseRequest;
use slice_core::wiki::setup::{ManagedPages, Note, Setup};
use slice_core::wiki::write::{PageRequest, WrittenPage};
use slice_core::wiki::{
    Anchors, AskedQuestion, GROUPS, NewPage, Origin, Page, PageId, Question, Rejected, Rejection,
    Source, Written, link_name,
};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

/// What a person's **Stop** leaves in the record. Without a reason it would go on by itself.
pub const STOPPED: &str = "You stopped it.";
pub(super) const REWRITTEN: &str =
    "The branch's history was rewritten, so Slice can't tell what changed. Rebuild the wiki.";
const NOT_JUDGED: &str = "The page check left it out.";

/// What to do.
pub enum Go {
    /// Everything since each page's baseline.
    New(Start),
    /// Every page again, from the newest commit.
    Rebuild,
    /// The rest of update `n`. `asked`: a person pressed a button.
    On { n: u32, asked: bool },
}

pub enum Start {
    Asked,
    /// It is due, as far as the interface knows: what waits, and since when.
    Due {
        waiting: Box<Merged>,
        noticed: Option<u64>,
    },
}

/// How a run ended.
pub enum End {
    /// `Board::record` says how far it got.
    Over,
    /// Every page is at the newest commit already.
    Nothing,
    /// Another window works on this wiki, or did since this one looked.
    Elsewhere,
    /// The commit the wiki is at isn't on the branch any more.
    Rewritten,
    /// GitHub, the repository or the disk stopped it before the first AI job, so it doesn't count as an attempt.
    Trouble(String),
}

/// Where a run stands, for the interface. Locked only for moments.
pub struct Board {
    pub record: UpdateRecord,
    /// Its number, once it is on disk.
    pub n: Option<u32>,
    pub stage: Stage,
    /// The pages being changed now, each with what its job is doing.
    pub doing: Vec<(PageId, String)>,
    /// Counts the changes.
    pub version: u64,
    /// Counts page and offer writes on disk.
    pub saved: u64,
    pub end: Option<End>,
    plan: Option<Judged>,
    again: Vec<u64>,
    /// As in [`Attempt`].
    judged: BTreeMap<PageId, (u32, String)>,
    owed: Vec<PlannedPage>,
}

impl Board {
    fn change<T>(&mut self, change: impl FnOnce(&mut Board) -> T) -> T {
        self.version += 1;
        change(self)
    }

    /// The next page or offer that waits and that nobody works on.
    fn next(&self) -> Option<PageId> {
        let pages = self.record.pages.iter().map(|p| (p.id, &p.outcome));
        let created = self.record.created.iter().map(|c| (c.id, &c.outcome));
        pages
            .chain(created)
            .filter(|(_, outcome)| **outcome == Outcome::Waiting)
            .map(|(id, _)| id)
            .find(|id| !self.doing.iter().any(|(busy, _)| busy == id))
    }

    fn outcome(&mut self, id: PageId, is: Outcome) {
        let pages = self.record.pages.iter_mut().map(|p| (p.id, &mut p.outcome));
        let created = self
            .record
            .created
            .iter_mut()
            .map(|c| (c.id, &mut c.outcome));
        if let Some((_, outcome)) = pages.chain(created).find(|(known, _)| *known == id) {
            *outcome = is;
        }
    }
}

pub struct Run {
    pub machine: Arc<dyn Machine>,
    pub merges: Arc<dyn Merges>,
    pub slots: Slots,
    pub store: Store,
    cancel: AtomicBool,
    board: Mutex<Board>,
    /// The record's file, held until the run ends. Locked while it is written, so an older state never lands last.
    file: Mutex<Option<RunFile>>,
}

/// What all pages of one run share.
struct Shared {
    copy: SharedCopy,
    /// The commit the pages are brought up to.
    commit: String,
    merged: Merged,
    skip: Vec<String>,
    instructions: Vec<String>,
    notes: Vec<Note>,
    /// Where the wiki was. A page made by hand has no baseline of its own.
    processed: String,
}

/// Ends its run also when a thread panicked, so the interface never waits for one that is gone.
struct Ending<'a>(&'a Run);

impl Drop for Ending<'_> {
    fn drop(&mut self) {
        self.0.close(End::Over);
    }
}

impl Stops for Run {
    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Acquire)
    }

    fn halt(&self, why: String) {
        self.board().change(|board| {
            if !self.cancel.swap(true, Ordering::AcqRel) {
                board.record.stopped = Some(why);
            }
        });
    }
}

impl Run {
    pub fn new(
        machine: Arc<dyn Machine>,
        merges: Arc<dyn Merges>,
        slots: Slots,
        store: Store,
        record: UpdateRecord,
    ) -> Run {
        Run {
            machine,
            merges,
            slots,
            store,
            cancel: AtomicBool::new(false),
            board: Mutex::new(Board {
                record,
                n: None,
                stage: Stage::Gathering,
                doing: Vec::new(),
                version: 1,
                saved: 0,
                end: None,
                plan: None,
                again: Vec::new(),
                judged: BTreeMap::new(),
                owed: Vec::new(),
            }),
            file: Mutex::new(None),
        }
    }

    pub fn board(&self) -> MutexGuard<'_, Board> {
        lock(&self.board)
    }

    /// Ends the jobs. What is left goes on at the next start.
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Release);
    }

    pub fn work(&self, go: Go) {
        let _ending = Ending(self);
        // The copy is removed after the run is closed: its host may take minutes to answer.
        match self.prepare(go) {
            Ok(shared) => {
                self.judge_and_edit(&shared);
                self.save_record();
                self.close(End::Over);
            }
            Err(end) => self.close(end),
        }
    }

    // -----------------------------------------------------------------------
    // Judging and editing

    fn judge_and_edit(&self, shared: &Shared) {
        let (rebuild, judged) = {
            let board = self.board();
            (board.record.rebuild, board.plan.is_some())
        };
        if !rebuild && !judged {
            let Some(mut plan) = self.plan_update(shared) else {
                return;
            };
            self.include_unanswered(&mut plan);
            let over = self.take(plan, shared);
            // Before any page changes, so going on does the rest and nothing twice.
            self.save_record();
            if over {
                return self.settle_the_rest(shared, true);
            }
        }
        self.board().change(|board| board.stage = Stage::Editing);
        self.settle_the_rest(shared, false);
        std::thread::scope(|scope| {
            for _ in 0..MAX_RUNNING {
                scope.spawn(|| self.edit(shared));
            }
        });
        self.finish(shared);
    }

    /// Produces the update plan: skips the judge AI job when nothing merged and only newly added custom questions
    /// are waiting to be answered.
    fn plan_update(&self, shared: &Shared) -> Option<Judged> {
        let pages = self.pages();
        let nothing_merged = shared.merged.from == shared.merged.to
            && shared.merged.prs.is_empty()
            && shared.merged.direct.is_empty()
            && self.board().owed.is_empty();
        let all_at_commit = pages
            .iter()
            .filter(|p| p.archived.is_none())
            .all(|p| p.baseline.is_none() || p.baseline.as_deref() == Some(&shared.commit));
        if nothing_merged && all_at_commit {
            let judged = pages
                .iter()
                .map(|page| (page.id, as_judged(page, shared)))
                .collect();
            self.board().change(|board| board.judged = judged);
            let checks = pages
                .iter()
                .filter(|p| p.archived.is_none())
                // [`Run::include_unanswered`] picks those with a question.
                .map(|p| PageCheck {
                    page: p.id,
                    listed: Vec::new(),
                    check: Check::NoChange,
                    reason: String::new(),
                    evidence: String::new(),
                    anchors: Anchors::default(),
                })
                .collect();
            return Some(Judged {
                pages: checks,
                create: Vec::new(),
                questions: Vec::new(),
            });
        }
        self.judge(shared)
    }

    /// Ensures every non-archived page with unanswered custom questions is scheduled for change, even after an
    /// unrelated merge where the judge left it unchanged. In an update nobody asked for, questions that were all tried
    /// wait until the changes touch their page.
    fn include_unanswered(&self, plan: &mut Judged) {
        let pages = self.pages();
        let asked = self.board().record.asked;
        for page in pages
            .iter()
            .filter(|p| p.archived.is_none() && !p.unanswered.is_empty())
        {
            let touched = |c: &PageCheck| c.page == page.id && !c.listed.is_empty();
            if !asked && !page.untried() && !plan.pages.iter().any(touched) {
                continue;
            }
            let reason = format!(
                "Answer newly added question(s): {}",
                page.unanswered.join(" ")
            );
            if let Some(existing) = plan.pages.iter_mut().find(|c| c.page == page.id) {
                if existing.check == Check::NoChange {
                    existing.check = Check::Change;
                    if existing.listed.is_empty() {
                        existing.listed.push(slice_core::wiki::judge::Why::Added);
                    }
                    existing.reason = reason;
                } else if existing.check == Check::Change {
                    existing.reason = format!("{} {reason}", existing.reason);
                }
            } else {
                plan.pages.push(PageCheck {
                    page: page.id,
                    listed: vec![slice_core::wiki::judge::Why::Added],
                    check: Check::Change,
                    reason,
                    evidence: String::new(),
                    anchors: Anchors::default(),
                });
            }
        }
    }

    fn judge(&self, shared: &Shared) -> Option<Judged> {
        self.board().change(|board| board.stage = Stage::Judging);
        let mut pages = self.pages();
        for page in pages.iter_mut().filter(|page| page.stale()) {
            // Its changes are looked at again, from the baseline it had before them.
            page.drop_stale();
            let _ = self.store.revisit(page.id, Page::drop_stale);
        }
        let archived = pages.iter().filter(|p| p.archived.is_some());
        let archived: Vec<String> = archived.map(|p| p.title().to_owned()).collect();
        let refused = |page: &Page| {
            let mut refused = page.rejected.iter().rev();
            let refused = refused.find(|r| r.what == Rejected::Archive)?;
            Some((page.id, refused.cited.clone()))
        };
        let keep: Vec<_> = pages.iter().filter_map(refused).collect();
        // One that waits for an answer isn't offered twice either.
        let offers = self.store.offers();
        let declined = offers.iter().map(settled_offer);
        // Nor is one that this update adds anyway.
        let declined: Vec<DeclinedPage> =
            declined.chain(self.board().owed.iter().map(owed)).collect();
        let judged = pages.iter().map(|page| (page.id, as_judged(page, shared)));
        let judged = judged.collect();
        self.board().change(|board| board.judged = judged);
        let texts = texts(&pages, &shared.processed);
        let texts: Vec<PageText> = texts.into_iter().map(|(_, text)| text).collect();
        let asked: Vec<AskedQuestion> = self
            .store
            .questions()
            .into_iter()
            .map(|q| AskedQuestion {
                pr: q.pr,
                question: q.question,
                page: q.page,
            })
            .collect();
        let _slot = self.slots.wait(&self.cancel)?;
        let answer = shared.copy.ask(self, |copy| {
            let request = JudgeRequest {
                copy: at_commit(copy, shared)?,
                runner: self.runner(),
                pages: texts.clone(),
                archived: archived.clone(),
                declined: declined.clone(),
                keep: keep.clone(),
                merged: shared.merged.clone(),
                skip: shared.skip.clone(),
                instructions: shared.instructions.clone(),
                notes: shared.notes.clone(),
                asked: asked.clone(),
            };
            self.count(self.machine.judge(request, &self.cancel, &mut |_| {}))
        });
        match answer {
            Ok((judged, _)) => Some(judged),
            Err(e) => {
                // Without an answer no page has a result: the whole update ends here, whatever the error.
                if !self.cancelled() {
                    self.halt(e.message);
                }
                None
            }
        }
    }

    /// Puts what the judge said into the record. True when that is more than may be done without asking.
    fn take(&self, mut plan: Judged, shared: &Shared) -> bool {
        if !plan.questions.is_empty() {
            let _ = self.store.merge_questions(plan.questions.clone(), now());
        }
        let offers = self.store.offers();
        let there = self.pages();
        let mut titles: BTreeSet<String> = there.iter().map(|p| link_name(p.title())).collect();
        plan.create.extend(self.board().owed.iter().cloned());
        plan.create
            .retain(|new| titles.insert(link_name(&new.plan.title)));
        let created: Vec<Created> = plan
            .create
            .iter()
            .map(|new| {
                let same = |o: &&NewPage| link_name(o.page.title()) == link_name(&new.plan.title);
                Created {
                    id: offers.iter().find(same).map_or_else(new_id, |o| o.id),
                    title: new.plan.title.clone(),
                    reason: new.reason.clone(),
                    outcome: Outcome::Waiting,
                }
            })
            .collect();
        let checks: HashMap<PageId, &PageCheck> = plan.pages.iter().map(|c| (c.page, c)).collect();
        let pages: Vec<PageUpdate> = texts(&there, &shared.processed)
            .into_iter()
            .filter_map(|(page, text)| {
                let update = |check, listed, reason, outcome| PageUpdate {
                    id: page.id,
                    title: text.title.clone(),
                    listed,
                    check,
                    reason,
                    outcome,
                };
                let failed = |why: &str| Outcome::Failed { why: why.into() };
                let Some(check) = checks.get(&page.id) else {
                    // One that a person made since isn't missing.
                    let known = page.baseline.is_some();
                    let outcome = failed(NOT_JUDGED);
                    return known
                        .then(|| update(Check::NoChange, Vec::new(), String::new(), outcome));
                };
                let outcome = match check.check {
                    Check::NoChange if check.listed.is_empty() => return None,
                    Check::NoChange => Outcome::Unchanged,
                    Check::Change | Check::Archive => Outcome::Waiting,
                    Check::Lost => failed(REWRITTEN),
                };
                let listed = check.listed.clone();
                Some(update(check.check, listed, check.reason.clone(), outcome))
            })
            .collect();
        let changes = pages.iter().filter(|p| p.check == Check::Change).count() + created.len();
        let limit = self.store.effective_setup().unwrap_or_default().limits;
        self.board().change(|board| {
            board.owed.clear();
            // What it did before it had to go on at another commit stays in the record.
            let done = std::mem::replace(&mut board.record.pages, pages);
            let again = |id| board.record.pages.iter().any(|new| new.id == id);
            let done: Vec<_> = done.into_iter().filter(|old| !again(old.id)).collect();
            board.record.pages.extend(done);
            let offered = std::mem::replace(&mut board.record.created, created);
            // Behind the new ones, which are found by their place in the plan.
            board.record.created.extend(offered);
            let over = !board.record.asked && changes > limit.pages_per_update as usize;
            if over {
                board.record.waits = Some(plan);
            } else {
                board.plan = Some(plan);
            }
            over
        })
    }

    /// What needs no AI: pages that stay as they are move their baselines, and pages about something that is gone are
    /// offered for archiving. With `only_unchanged`, those wait too.
    fn settle_the_rest(&self, shared: &Shared, only_unchanged: bool) {
        let (plan, judged, rebuild) = {
            let board = self.board();
            let record = &board.record;
            let plan = board.plan.clone().or_else(|| record.waits.clone());
            (plan, board.judged.clone(), record.rebuild)
        };
        let mut saved = false;
        if rebuild {
            saved |= self.free_the_lost(shared);
        }
        for check in plan.into_iter().flat_map(|plan| plan.pages) {
            match check.check {
                Check::NoChange => {
                    let settled = self.store.revisit(check.page, |page| {
                        // A page that changed since the judge read it is left to the next update.
                        let same = judged.get(&check.page) == Some(&as_judged(page, shared));
                        if page.archived.is_none() && same {
                            page.settle(&shared.commit, check.anchors);
                            true
                        } else {
                            false
                        }
                    });
                    saved |= matches!(settled, Ok(true));
                }
                Check::Archive if !only_unchanged && self.waits(check.page) => {
                    let id = check.page;
                    let outcome = self.archive(check, shared);
                    let failed = |why| Outcome::Failed { why };
                    self.done(id, outcome.unwrap_or_else(failed));
                }
                Check::Archive | Check::Change | Check::Lost => {}
            }
        }
        if saved {
            self.board().change(|board| board.saved += 1);
        }
    }

    /// Pages that a rebuild can't write keep their text and their baseline: the next update compares them with what merged
    /// since. One whose baseline isn't on the branch any more can't be compared, so it starts anew from here.
    fn free_the_lost(&self, shared: &Shared) -> bool {
        let (branch, kept) = {
            let board = self.board();
            let kept = board.record.pages.iter();
            let kept = kept.filter(|p| p.outcome == Outcome::Unchanged);
            let kept: Vec<PageId> = kept.map(|p| p.id).collect();
            (board.record.branch.clone(), kept)
        };
        let mut lost: HashMap<String, bool> = HashMap::new();
        let mut saved = false;
        for id in kept {
            let Ok(page) = self.store.page_now(id) else {
                continue;
            };
            let from = baseline(&page, shared);
            let lost = lost.entry(from).or_insert_with_key(|from| {
                let since = self.merges.merged_since(&branch, from, &shared.commit);
                // While GitHub doesn't answer, nothing is given up.
                matches!(since, Ok(Since::Ahead | Since::Rewritten))
            });
            if *lost {
                let anew = |page: &mut Page| page.settle(&shared.commit, Anchors::default());
                if self.store.revisit(id, anew).is_ok() {
                    saved = true;
                }
            }
        }
        saved
    }

    fn waits(&self, id: PageId) -> bool {
        let board = self.board();
        let mut pages = board.record.pages.iter();
        pages.any(|p| p.id == id && p.outcome == Outcome::Waiting)
    }

    fn archive(&self, check: PageCheck, shared: &Shared) -> Result<Outcome, String> {
        let read = self.read(check.page)?;
        let (started, judged) = {
            let board = self.board();
            let judged = board.judged.get(&check.page).cloned();
            (board.record.started, judged)
        };
        // Perhaps after the judge read it. It keeps its baseline: what merged may still ask for a change.
        let refused = |r: &Rejection| r.what == Rejected::Archive && r.at >= started;
        if read.rejected.iter().any(refused) {
            return Ok(Outcome::TurnedDown);
        }
        if judged != Some(as_judged(&read, shared)) {
            return Err(EDITED.into());
        }
        let before = baseline(&read, shared);
        let landing = self.landing(&read, &before, &check.reason, Vec::new(), shared);
        let archive = |now: &mut Page| landing.archive(now, check.anchors);
        self.store.revisit(check.page, archive).map_err(not_saved)?
    }

    /// One of two threads that write pages.
    fn edit(&self, shared: &Shared) {
        while self.board().next().is_some() {
            let Some(_slot) = self.slots.wait(&self.cancel) else {
                return;
            };
            let id = {
                let mut board = self.board();
                let Some(id) = board.next() else { return };
                board.change(|board| board.doing.push((id, String::new())));
                id
            };
            let outcome = match self.change(id, shared) {
                Ok(outcome) => outcome,
                Err(e) => match e.kind {
                    JobErrorKind::Limited
                    | JobErrorKind::SignedOut
                    | JobErrorKind::NotInstalled => {
                        self.halt(e.message);
                        Outcome::Waiting
                    }
                    _ if self.cancelled() => Outcome::Waiting,
                    _ => Outcome::Failed { why: e.message },
                },
            };
            self.done(id, outcome);
        }
    }

    /// Notes what came of page or offer `id`.
    fn done(&self, id: PageId, outcome: Outcome) {
        self.board().change(|board| {
            board.outcome(id, outcome);
            board.doing.retain(|(busy, _)| *busy != id);
            board.saved += 1;
        });
        self.save_record();
    }

    fn change(&self, id: PageId, shared: &Shared) -> Result<Outcome, JobError> {
        let (rebuild, new, check) = {
            let board = self.board();
            let plan = board.plan.as_ref();
            let new = board.record.created.iter().position(|c| c.id == id);
            let new = new.and_then(|i| plan?.create.get(i).cloned());
            let check = plan.and_then(|p| p.pages.iter().find(|c| c.page == id).cloned());
            (board.record.rebuild, new, check)
        };
        match (new, check) {
            (Some(new), _) => self.create(id, new.plan, new.reason, shared),
            (None, _) if rebuild => self.write_again(id, shared),
            (None, Some(check)) => {
                // A newly created custom page with no sources/baseline yet is written whole rather than patched.
                let fresh_custom = self.read(id).ok().is_some_and(|p| {
                    !p.unanswered.is_empty() && p.sources.is_empty() && p.baseline.is_none()
                });
                if fresh_custom {
                    self.write_again(id, shared)
                } else {
                    self.revise(check, shared)
                }
            }
            (None, None) => Err(failure(NOT_JUDGED.into())),
        }
    }

    fn revise(&self, check: PageCheck, shared: &Shared) -> Result<Outcome, JobError> {
        let id = check.page;
        let read = self.read(id).map_err(failure)?;
        // Its lines as they stand at the new commit: what the job reads and cites.
        let mut page = read.clone();
        page.drop_stale();
        let before = baseline(&page, shared);
        // It was brought back from the archive, or its proposal doesn't fit any more: the judge compared it with less than
        // it has missed.
        if self.board().judged.get(&id).map(|(_, from)| from) != Some(&before) {
            return match before == shared.commit {
                // Slice died after it settled the page, before the record said so.
                true => Ok(Outcome::Unchanged),
                false => Err(failure(EDITED.into())),
            };
        }
        page.settle(&shared.commit, check.anchors.clone());
        let text = PageText {
            baseline: before.clone(),
            ..PageText::of(&page, &self.pages(), &shared.processed)
        };
        // Until this job lands, nobody has looked: one that fails or is stopped is tried again.
        let looks_anew = self.store.revisit(id, |page| page.tried.clear());
        looks_anew.map_err(|e| failure(not_saved(e)))?;
        let request = |copy: CleanCopy| ReviseRequest {
            copy,
            runner: self.runner(),
            page: text.clone(),
            saved: page.body().to_owned(),
            pending: page.pending().cloned(),
            next_source: page.next_source(),
            reason: check.reason.clone(),
            evidence: check.evidence.clone(),
            others: self.others(id),
            merged: shared.merged.clone(),
            rejected: page.rejected.clone(),
            skip: shared.skip.clone(),
            instructions: shared.instructions.clone(),
            notes: shared.notes.clone(),
        };
        let (revised, _) = shared.copy.ask(self, |copy| {
            let request = request(at_commit(copy, shared)?);
            let say = &mut |line: &str| self.say(id, line);
            self.count(self.machine.revise(request, &self.cancel, say))
        })?;
        let prs: BTreeSet<u32> = revised.edits.changes.iter().filter_map(|c| c.pr).collect();
        let prs = prs.into_iter().collect();
        let landing = self.landing(&read, &before, &check.reason, prs, shared);
        let landed = self.store.revisit(id, |now| {
            landing.edits(
                now,
                revised.edits,
                check.anchors,
                revised.turned_down,
                revised.removed,
            )
        });
        landed.map_err(|e| failure(not_saved(e)))?.map_err(failure)
    }

    /// A page of a rebuild.
    fn write_again(&self, id: PageId, shared: &Shared) -> Result<Outcome, JobError> {
        let read = self.read(id).map_err(failure)?;
        let questions: Vec<String> = read.questions.iter().flat_map(Question::words).collect();
        let default = match read.questions.as_slice() {
            [Question::Default(id)] => Some(*id),
            _ => None,
        };
        let plan = Planned {
            default,
            title: read.title().to_owned(),
            group: read.group.clone(),
            questions,
            start_from: Vec::new(),
        };
        let written = self.page(id, &plan, shared)?;
        let mut before = read.clone();
        before.drop_stale();
        let before = baseline(&before, shared);
        let reason = "Written again from the newest commit.";
        let landing = self.landing(&read, &before, reason, Vec::new(), shared);
        let landed = self.store.revisit(id, |now| landing.whole(now, written));
        landed.map_err(|e| failure(not_saved(e)))?.map_err(failure)
    }

    /// Writes a new page and offers it.
    fn create(
        &self,
        id: PageId,
        plan: Planned,
        reason: String,
        shared: &Shared,
    ) -> Result<Outcome, JobError> {
        let before = self.store.offers().into_iter().find(|o| o.id == id);
        let started = self.board().record.started;
        if before.as_ref().is_some_and(|o| declined_since(o, started)) {
            return Ok(Outcome::TurnedDown);
        }
        let written = self.page(id, &plan, shared)?;
        let removed = written.removed.clone();
        let paths = written.sources.values().filter_map(Source::lines);
        let paths = paths.map(|lines| lines.path.as_str()).collect();
        let prs = touching(&shared.merged.prs, &paths).collect();
        let page = written_page(id, &plan, 0, written, &shared.commit, self.runner(), prs);
        let offer = NewPage {
            id,
            page,
            reason,
            declined: None,
        };
        let offered = self.store.offer_page(&offer, before.as_ref());
        Ok(match offered.map_err(|e| failure(not_saved(e)))? {
            true => Outcome::Proposed { removed },
            // A person answered the earlier offer meanwhile.
            false if self.store.has_page(id) => Outcome::Unchanged,
            false => Outcome::TurnedDown,
        })
    }

    /// The page job for `plan`.
    fn page(&self, id: PageId, plan: &Planned, shared: &Shared) -> Result<WrittenPage, JobError> {
        let (written, _) = shared.copy.ask(self, |copy| {
            let request = PageRequest {
                copy: at_commit(copy, shared)?,
                runner: self.runner(),
                page: plan.clone(),
                others: self.others(id),
                skip: shared.skip.clone(),
                instructions: shared.instructions.clone(),
                notes: shared.notes.clone(),
            };
            let say = &mut |line: &str| self.say(id, line);
            self.count(self.machine.page(request, &self.cancel, say))
        })?;
        Ok(written)
    }

    fn finish(&self, shared: &Shared) {
        let (branch, over) = {
            let board = self.board();
            let waiting = board.record.count(|o| *o == Outcome::Waiting);
            (board.record.branch.clone(), waiting == 0)
        };
        if !over {
            return;
        }
        // One made by hand went by the wiki's commit, which moves on now. No update has looked at it.
        let unread = self.pages();
        for page in unread.iter().filter(|page| page.baseline.is_none()) {
            let _ = self.store.revisit(page.id, |page| {
                page.baseline
                    .get_or_insert_with(|| shared.processed.clone());
            });
        }
        // First: cut off in between, the update is found unfinished and gets here again.
        let _ = self.store.bring_to(&branch, &shared.commit);
        self.board().change(|board| {
            board.record.finished = Some(now());
            board.record.stopped = None;
            // New pages that failed are the next update's.
            let failed = |c: &Created| matches!(c.outcome, Outcome::Failed { .. });
            let owes = board.record.created.iter().any(failed);
            board.plan = board.plan.take().filter(|_| owes).map(|plan| Judged {
                pages: Vec::new(),
                ..plan
            });
        });
    }

    // -----------------------------------------------------------------------
    // Small things

    /// The pages of the wiki, archived ones included, in reading order.
    fn pages(&self) -> Vec<Page> {
        let (mut pages, _) = self.store.load(Vec::new());
        pages.sort_by_cached_key(|page| {
            let group = GROUPS.iter().position(|g| *g == page.group);
            let place = group.unwrap_or(GROUPS.len());
            (
                place,
                page.group.clone(),
                page.order,
                page.title().to_owned(),
            )
        });
        pages
    }

    fn runner(&self) -> Runner {
        self.board().record.runner.clone()
    }

    /// Page `id` for a job that starts now.
    fn read(&self, id: PageId) -> Result<Page, String> {
        match self.store.page_now(id) {
            Ok(page) if page.archived.is_some() => Err("Someone archived it.".into()),
            Ok(page) => Ok(page),
            Err(Refusal::Deleted) => Err("Someone deleted it.".into()),
            Err(refusal) => Err(format!("Slice couldn't read the page: {}.", why(refusal))),
        }
    }

    /// The wiki's other pages, by title with their questions.
    fn others(&self, id: PageId) -> Vec<(String, Vec<String>)> {
        let words = |page: &Page| page.questions.iter().flat_map(Question::words).collect();
        self.pages()
            .iter()
            .filter(|page| page.id != id && page.archived.is_none())
            .map(|page| (page.title().to_owned(), words(page)))
            .collect()
    }

    fn landing<'a>(
        &self,
        read: &'a Page,
        before: &'a str,
        reason: &'a str,
        prs: Vec<u32>,
        shared: &'a Shared,
    ) -> Landing<'a> {
        let runner = self.runner();
        // As the effective setup says now. When it can't be read, asking is the careful answer.
        let setup = self.store.effective_setup();
        Landing {
            read,
            commit: &shared.commit,
            before,
            save: setup.is_ok_and(|s| s.managed_pages == ManagedPages::Save),
            reason,
            by: autowiki(),
            written: Written {
                prs,
                commit: shared.commit.clone(),
                tool: runner.harness,
                model: runner.model,
            },
        }
    }

    fn say(&self, id: PageId, line: &str) {
        self.board().change(|board| {
            if let Some((_, doing)) = board.doing.iter_mut().find(|(busy, _)| *busy == id) {
                line.clone_into(doing);
            }
        });
    }

    /// Notes the AI jobs behind an answer, whatever came of them.
    fn count<T>(&self, worked: Worked<T>) -> Result<T, JobError> {
        self.board()
            .change(|board| board.record.jobs.extend(worked.jobs));
        worked.result
    }

    fn attempt(&self) -> Attempt {
        let board = self.board();
        Attempt {
            record: board.record.clone(),
            plan: board.plan.clone(),
            again: board.again.clone(),
            judged: board.judged.clone(),
            owed: board.owed.clone(),
        }
    }

    fn write_record(&self) -> Result<(), Refusal> {
        let file = lock(&self.file);
        let attempt = self.attempt();
        file.as_ref()
            .map_or(Ok(()), |file| file.write_update(&attempt))
    }

    /// A record that can't be saved is no reason to stop: the pages are, each with its baseline.
    fn save_record(&self) {
        let _ = self.write_record();
    }

    /// Lets go of the record's file, then says how the run ended, once.
    fn close(&self, end: End) {
        *lock(&self.file) = None;
        self.board().change(|board| {
            board.doing.clear();
            board.end.get_or_insert(end);
        });
    }
}

/// The pages an update looks at, as they would read without a stale proposal, beside the pages themselves.
fn texts(pages: &[Page], processed: &str) -> Vec<(Page, PageText)> {
    let live = pages.iter().filter(|page| page.archived.is_none());
    live.map(|page| {
        let mut page = page.clone();
        page.drop_stale();
        let text = PageText::of(&page, pages, processed);
        (page, text)
    })
    .collect()
}

/// What a verdict on `page` rests on: its revision, and the commit it was compared from.
fn as_judged(page: &Page, shared: &Shared) -> (u32, String) {
    (page.current().id, baseline(page, shared))
}

fn baseline(page: &Page, shared: &Shared) -> String {
    page.baseline
        .clone()
        .unwrap_or_else(|| shared.processed.clone())
}

/// The copy, unless it had to be made again after the history was rewritten: then it holds something else.
fn at_commit(copy: &CleanCopy, shared: &Shared) -> Result<CleanCopy, JobError> {
    match copy.commit == shared.commit {
        true => Ok(copy.clone()),
        false => Err(failure(REWRITTEN.into())),
    }
}

/// A person turned `offer` down at `started` or later. In the same second their answer counts: at worst a page isn't
/// offered again that they refused a moment before.
fn declined_since(offer: &NewPage, started: u64) -> bool {
    let declined = offer.declined.as_ref();
    declined.is_some_and(|declined| declined.at >= started)
}

/// A new page that an earlier update left, as the judge gets it. It has no text yet that could rest on anything.
fn owed(new: &PlannedPage) -> DeclinedPage {
    DeclinedPage {
        title: new.plan.title.clone(),
        questions: new.plan.questions.clone(),
        cited: Vec::new(),
    }
}

/// An offer that waits or was turned down, as the judge gets it.
fn settled_offer(offer: &NewPage) -> DeclinedPage {
    DeclinedPage {
        title: offer.page.title().to_owned(),
        questions: offer
            .page
            .questions
            .iter()
            .flat_map(Question::words)
            .collect(),
        cited: offer.page.sources.values().cloned().collect(),
    }
}
