//! What the screen knows of a wiki's updates: read from disk with the pages, and asked by the page.

use super::run::REWRITTEN;
use super::{Block, Freshness, Updates};
use crate::autowiki::record::{Outcome, PageUpdate, UpdateRecord};
use crate::autowiki::{Saved, Wiki};
use crate::github::merged::Since;
use slice_core::wiki::judge::Check;
use slice_core::wiki::merged::MergedPr;
use slice_core::wiki::{Page, Source, text};
use std::collections::BTreeSet;
use std::time::Instant;

impl Updates {
    /// What is on disk, as a look that began at `begun` found it.
    pub(in crate::autowiki) fn take_in(&mut self, saved: Saved, begun: Instant) {
        let Saved {
            mut past,
            unasked,
            held,
            newest,
            processed,
            settings,
            setup,
            device_setup,
            setup_trouble,
            offers,
            questions,
            repo_setup_state,
            approved_repo: _,
        } = saved;
        let ours = held.is_some() && held == self.work.ours(begun);
        self.elsewhere = held.is_some() && !ours;
        if let Some(n) = held {
            past.retain(|(other, _)| *other != n);
            // Read just before it ended here: what its threads said is newer.
            let ended = std::mem::take(&mut self.past).into_iter().next();
            let ended = ended.filter(|(other, _)| ours && *other == n && self.running.is_none());
            past.splice(0..0, ended);
        }
        self.past = past;
        let at =
            |p: &Option<super::Processed>| p.as_ref().map(|p| (p.branch.clone(), p.commit.clone()));
        if at(&self.processed) != at(&processed) {
            self.work.forget_head(processed.as_ref());
            self.waiting = None;
        }
        self.processed = processed;
        self.settings = settings;
        self.setup = setup;
        self.device_setup = device_setup;
        self.offers = offers;
        self.questions = questions;
        self.repo_setup_state = repo_setup_state;
        self.work.unasked = unasked;
        self.work.newest = newest;
        self.work.setup_trouble = setup_trouble;
        self.work.dirty = true;
    }

    /// The newest update that couldn't bring `page` up to date, unless something did since.
    pub(super) fn failure(&self, page: &Page) -> Option<(&PageUpdate, &str)> {
        for (_, record) in &self.past {
            let update = record.pages.iter().find(|p| p.id == page.id);
            match update.map(|p| (p, &p.outcome)) {
                Some((update, Outcome::Failed { why })) => return Some((update, why)),
                Some((_, Outcome::Waiting)) | None => {}
                Some(_) => return None,
            }
            // Not listed: nothing affected it, so that update settled it.
            if page.baseline.as_deref() == Some(&record.commit) {
                return None;
            }
        }
        None
    }

    /// Why updates can't go on, as far as the pages say.
    pub(super) fn lost_page(&self, pages: &[Page]) -> Option<Block> {
        let lost = |page: &&Page| {
            page.archived.is_none()
                && self
                    .failure(page)
                    .is_some_and(|(update, _)| update.check == Check::Lost)
        };
        pages.iter().find(lost).map(|_| Block::Rewritten)
    }
}

impl Wiki {
    pub fn freshness(&self, page: &Page) -> Freshness {
        let updates = &self.updates;
        if page.archived.is_some() {
            return Freshness::Current;
        }
        if let Some((_, why)) = updates.failure(page) {
            return Freshness::Failed(why.to_owned());
        }
        let Some(waiting) = &updates.waiting else {
            return Freshness::Current;
        };
        let from = compared_from(page).unwrap_or(&waiting.from);
        if from == waiting.to {
            return Freshness::Current;
        }
        let merged = match updates.work.since.get(from) {
            Some(Since::Merged(merged)) => merged,
            Some(Since::Ahead) => return Freshness::Current,
            Some(Since::Rewritten) => return Freshness::Failed(REWRITTEN.into()),
            // The wiki's own commit, or one that Slice is only just reading from.
            None => waiting,
        };
        let paths = cited_paths(page);
        let prs: Vec<u32> = touching(&merged.prs, &paths).collect();
        let mut pushed = merged.direct_files.iter();
        let direct = pushed.any(|path| paths.contains(path.as_str()));
        match prs.is_empty() && !direct {
            true => Freshness::Current,
            false => Freshness::Behind { prs, direct },
        }
    }

    /// The updates that covered PR `n`, newest first, for its page in the inbox.
    pub fn updates_of(&self, n: u32) -> impl Iterator<Item = &UpdateRecord> {
        self.updates
            .past
            .iter()
            .map(|(_, record)| record)
            .filter(move |record| record.prs.iter().any(|(number, _)| *number == n))
    }
}

/// The commit that the next update compares the page from, as [`Page::drop_stale`] would leave it. `None`: the wiki's.
pub(super) fn compared_from(page: &Page) -> Option<&str> {
    let before = page.proposal.as_ref().filter(|_| page.stale());
    before.map_or(&page.baseline, |p| &p.before).as_deref()
}

/// The files that the page cites as it reads now, without those that only an older revision does.
fn cited_paths(page: &Page) -> BTreeSet<&str> {
    let markers = text::markers_in(page.body());
    let cited = markers.iter().filter_map(|(_, id)| page.sources.get(*id));
    let comments = page.reasons.iter().filter_map(|r| r.comment.as_ref());
    cited
        .filter_map(Source::lines)
        .chain(comments)
        .map(|lines| lines.path.as_str())
        .collect()
}

/// The PRs that changed one of `paths`, in their order.
pub(super) fn touching<'a>(
    prs: &'a [MergedPr],
    paths: &'a BTreeSet<&str>,
) -> impl Iterator<Item = u32> + 'a {
    let touches = |pr: &&MergedPr| pr.files.iter().any(|file| paths.contains(file.as_str()));
    prs.iter().filter(touches).map(|pr| pr.number)
}
