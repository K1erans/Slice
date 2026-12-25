//! Before the first AI job: the clean copy, what merged, and the record that makes it an attempt.

use super::*;

const BY_HAND: &str = "It was made by hand and has no questions that Slice could write it from.";

impl Run {
    pub(super) fn prepare(&self, go: Go) -> Result<Shared, End> {
        let first = self.store.last_run();
        if first.is_some_and(|run| run.record.unfinished()) {
            return Err(End::Elsewhere);
        }
        let saved = self.store.saved();
        if saved.held.is_some() {
            return Err(End::Elsewhere);
        }
        let setup = self.store.effective_setup().map_err(End::Trouble)?;
        match go {
            Go::New(start) => {
                if let Start::Due { waiting, noticed } = start
                    && !still_due(&saved, &waiting, noticed)
                {
                    return Err(End::Elsewhere);
                }
                self.start(saved, setup, false)
            }
            Go::Rebuild => self.start(saved, setup, true),
            Go::On { n, asked } => self.go_on(saved, setup, n, asked),
        }
    }

    fn start(&self, saved: Saved, setup: Setup, rebuild: bool) -> Result<Shared, End> {
        let held = self.copy(None)?;
        let (branch, commit) = (held.copy.branch.clone(), held.copy.commit.clone());
        if rebuild && !setup.groups.is_empty() {
            crate::autowiki::custom::sync_groups_in_store(
                &self.store,
                &setup.groups,
                self.runner().harness,
            );
        }
        let pages = self.pages();
        let owed = self.owed();
        let has_unanswered = pages
            .iter()
            .any(|p| p.archived.is_none() && !p.unanswered.is_empty());
        let (merged, processed) = if rebuild {
            let from = saved.processed.map_or_else(|| commit.clone(), |p| p.commit);
            let merged = Merged {
                from: from.clone(),
                to: commit.clone(),
                ..Merged::default()
            };
            (merged, from)
        } else {
            let processed = saved.processed.ok_or(End::Elsewhere)?;
            let texts = texts(&pages, &processed.commit);
            let done = texts.iter().all(|(_, text)| text.baseline == commit);
            if processed.commit == commit && done && owed.is_empty() && !has_unanswered {
                return Err(End::Nothing);
            }
            let merged = self.gather(&texts, &processed, &held.copy)?;
            (merged, processed.commit)
        };
        self.board().change(|board| {
            board.owed = owed;
            let record = &mut board.record;
            record.started = now();
            record.rebuild = rebuild;
            (record.branch, record.commit) = (branch, commit.clone());
            cover(record, &merged);
            if rebuild {
                let live = pages.iter().filter(|page| page.archived.is_none());
                record.pages = live.map(rebuilding).collect();
            }
        });
        let started = self.store.start_update(&self.attempt(), saved.newest);
        let (n, file) = started
            .map_err(|refusal| End::Trouble(why(refusal)))?
            .ok_or(End::Elsewhere)?;
        *lock(&self.file) = Some(file);
        self.board().change(|board| board.n = Some(n));
        Ok(Shared {
            copy: SharedCopy::new(held),
            commit,
            merged,
            skip: setup.skip,
            instructions: setup.instructions,
            notes: setup.notes,
            processed,
        })
    }

    /// The new pages that the last update left, but for those that a person turned down since.
    fn owed(&self) -> Vec<PlannedPage> {
        let Some(last) = self.store.last_update() else {
            return Vec::new();
        };
        let offers = self.store.offers();
        let turned_down = |new: &PlannedPage| {
            offers.iter().any(|offer| {
                link_name(offer.page.title()) == link_name(&new.plan.title)
                    && declined_since(offer, last.record.started)
            })
        };
        let mut owed = last.leaves();
        owed.retain(|new| !turned_down(new));
        owed
    }

    /// Takes update `n` up again, at its commit while the repository still has it.
    fn go_on(&self, saved: Saved, setup: Setup, n: u32, asked: bool) -> Result<Shared, End> {
        let claimed = self.store.claim_update(n);
        let (file, attempt) = claimed
            .map_err(|refusal| End::Trouble(why(refusal)))?
            .ok_or(End::Elsewhere)?;
        let left = attempt.leaves();
        let Attempt {
            mut record,
            plan,
            mut again,
            judged,
            mut owed,
        } = attempt;
        let open = record.finished.is_none() && (asked || record.stopped.is_none());
        // Nor does a rebuild ever go on by itself.
        if !open || (!asked && (record.waits.is_some() || record.rebuild)) {
            return Err(End::Elsewhere);
        }
        let mut plan = plan.or_else(|| record.waits.take());
        let kept = (!record.commit.is_empty()).then_some(record.commit.as_str());
        let mut held = self.copy(kept)?;
        let commit = held.copy.commit.clone();
        if commit == record.commit {
            // Asked for a commit, the copy can only say what the clone remembers as the default branch.
            held.copy.branch.clone_from(&record.branch);
        }
        let processed = saved.processed.map(|p| p.commit);
        let (merged, processed) = if record.rebuild {
            (
                Merged::default(),
                processed.unwrap_or_else(|| commit.clone()),
            )
        } else {
            let from = processed.ok_or(End::Elsewhere)?;
            let processed = Processed {
                branch: record.branch.clone(),
                commit: from,
                paused: false,
            };
            let texts = texts(&self.pages(), &processed.commit);
            let merged = self.gather(&texts, &processed, &held.copy)?;
            (merged, processed.commit)
        };
        if commit != record.commit {
            // What the judge said was about another commit. Pages that are done keep their own baselines.
            plan = None;
            if !record.rebuild {
                // But the pages it had yet to add are still missing.
                owed = left;
                let done =
                    |is: &Outcome| matches!(is, Outcome::Saved { .. } | Outcome::Proposed { .. });
                record.pages.retain(|page| done(&page.outcome));
                record.created.retain(|new| done(&new.outcome));
            }
            record.commit.clone_from(&commit);
            record.branch.clone_from(&held.copy.branch);
        }
        // Empty when Slice died after the wiki moved on: then the record has it all.
        if !record.rebuild && merged.from != merged.to {
            cover(&mut record, &merged);
        }
        if !asked {
            again.push(now());
        }
        self.board().change(|board| {
            record.runner = board.record.runner.clone();
            // Set when a person stopped it already.
            record.stopped = board.record.stopped.take();
            board.record = record;
            board.plan = plan;
            board.again = again;
            board.judged = judged;
            board.owed = owed;
            board.n = Some(n);
        });
        *lock(&self.file) = Some(file);
        self.recognise(&commit);
        // The count towards the day's limit must be on disk before a job runs.
        self.write_record().map_err(|refusal| {
            *lock(&self.file) = None;
            End::Trouble(why(refusal))
        })?;
        Ok(Shared {
            copy: SharedCopy::new(held),
            commit,
            merged,
            skip: setup.skip,
            instructions: setup.instructions,
            notes: setup.notes,
            processed,
        })
    }

    fn copy(&self, at: Option<&str>) -> Result<Held, End> {
        let held = Held::make(&self.machine, at).map_err(End::Trouble)?;
        match self.cancelled() {
            true => Err(End::Over),
            false => Ok(held),
        }
    }

    /// What merged since the oldest baseline that the branch still has, and at least since the wiki's own commit.
    fn gather(
        &self,
        texts: &[(Page, PageText)],
        processed: &Processed,
        copy: &CleanCopy,
    ) -> Result<Merged, End> {
        if copy.branch != processed.branch {
            return Err(End::Rewritten);
        }
        let since = |from: &str| {
            if self.cancelled() {
                return Err(End::Over);
            }
            if from == copy.commit {
                return Ok(Some(Merged {
                    from: from.to_owned(),
                    to: copy.commit.clone(),
                    ..Merged::default()
                }));
            }
            let since = self.merges.merged_since(&copy.branch, from, &copy.commit);
            match since.map_err(End::Trouble)? {
                Since::Merged(merged) => Ok(Some(*merged)),
                Since::Ahead | Since::Rewritten => Ok(None),
            }
        };
        let mut widest = since(&processed.commit)?.ok_or(End::Rewritten)?;
        let baselines: BTreeSet<&str> = texts
            .iter()
            .map(|(_, text)| text.baseline.as_str())
            .filter(|commit| *commit != processed.commit && *commit != copy.commit)
            .collect();
        // They are all on one line of history, so the longest holds the others.
        let size = |m: &Merged| (m.cut, m.prs.len() + m.direct.len());
        for baseline in baselines {
            if let Some(merged) = since(baseline)?.filter(|m| size(m) > size(&widest)) {
                widest = merged;
            }
        }
        Ok(widest)
    }

    /// A page or an offer saved just before Slice died is done, though the record doesn't say so.
    fn recognise(&self, commit: &str) {
        let (record, plan) = {
            let board = self.board();
            (board.record.clone(), board.plan.clone())
        };
        let ours = |written: &Written, at: u64| {
            written.commit == commit && (!record.rebuild || at >= record.started)
        };
        let waiting = |outcome: &Outcome| *outcome == Outcome::Waiting;
        for update in record.pages.iter().filter(|p| waiting(&p.outcome)) {
            let Ok(page) = self.store.page_now(update.id) else {
                continue;
            };
            let proposed = page.proposal.as_ref();
            let saved = page.revisions.iter().rev().find(
                |revision| matches!(&revision.origin, Origin::AutoWiki(w) if ours(w, revision.at)),
            );
            let removed = Vec::new();
            let outcome = if proposed.is_some_and(|p| ours(&p.written, p.at)) {
                Outcome::Proposed { removed }
            } else if let Some(revision) = saved {
                Outcome::Saved {
                    revision: revision.id,
                    removed,
                }
            } else {
                continue;
            };
            self.board().outcome(update.id, outcome);
        }
        let offers = self.store.offers();
        if plan.is_some() {
            for created in record.created.iter().filter(|c| waiting(&c.outcome)) {
                let offer = offers.iter().find(|offer| offer.id == created.id);
                if offer.is_some_and(|o| o.page.baseline.as_deref() == Some(commit)) {
                    let removed = Vec::new();
                    self.board()
                        .outcome(created.id, Outcome::Proposed { removed });
                }
            }
        }
    }
}

/// Whether an update that this window thought was due still is, by what is on disk now.
fn still_due(saved: &Saved, waiting: &Merged, noticed: Option<u64>) -> bool {
    let Some(processed) = &saved.processed else {
        return false;
    };
    let moment = Moment {
        settings: &saved.settings,
        paused: processed.paused,
        past: &saved.past,
        newest: saved.newest,
        unasked: &saved.unasked,
        waiting: Some(waiting),
        noticed,
        now: now(),
    };
    processed.commit == waiting.from && moment.due().is_some_and(|at| at <= moment.now)
}

/// Writes down what `record` covers.
fn cover(record: &mut UpdateRecord, merged: &Merged) {
    record.from.clone_from(&merged.from);
    let prs = merged.prs.iter();
    record.prs = prs.map(|pr| (pr.number, pr.title.clone())).collect();
    record.direct = merged.direct.len();
}

/// A page in the record of a rebuild.
fn rebuilding(page: &Page) -> PageUpdate {
    let (check, reason, outcome) = match page.questions.is_empty() {
        true => (Check::NoChange, BY_HAND, Outcome::Unchanged),
        false => (Check::Change, "", Outcome::Waiting),
    };
    PageUpdate {
        id: page.id,
        title: page.title().to_owned(),
        listed: Vec::new(),
        check,
        reason: reason.to_owned(),
        outcome,
    }
}
