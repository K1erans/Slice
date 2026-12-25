//! What a finished job does to its page. Pure: the page as it is on disk now, under the store's lock, against the one
//! the job read. A person may have changed it in between, in this window or in another.
//!
//! Each function leaves the page alone when it returns `Err`: why the update couldn't be saved, for people. The page
//! then keeps its baseline, so the next update covers the same changes again.

use crate::autowiki::record::Outcome;
use slice_core::wiki::proposal::apply;
use slice_core::wiki::write::{Removed, WrittenPage};
use slice_core::wiki::{
    Anchors, Change, Edits, Offered, Owner, Page, Proposal, Reason, Signed, Text, Written, text,
};

const ARCHIVED: &str = "Someone archived it during the update.";
const SETTLED: &str = "Someone answered its proposal during the update.";
pub const EDITED: &str = "Someone edited it during the update.";
const NO_FIT: &str = "Someone edited it during the update, and the changes don't fit the new text.";

/// An update's work on one page.
pub struct Landing<'a> {
    /// The page as the job read it.
    pub read: &'a Page,
    /// The commit the page describes from now on.
    pub commit: &'a str,
    /// The baseline before, which a proposal that can't be made any more gives back.
    pub before: &'a str,
    /// AutoWiki may save without asking on pages it manages.
    pub save: bool,
    /// Why the page changes, in one sentence.
    pub reason: &'a str,
    pub by: Signed,
    pub written: Written,
}

impl Landing<'_> {
    /// Nobody saved a revision since the job read the page.
    fn untouched(&self, now: &Page) -> bool {
        now.current().id == self.read.current().id
    }

    /// The page describes `commit` now. One that got a new text meanwhile only has its lines there, which the proposal on
    /// top rests on: nobody compared that text with what merged, so it keeps its baseline.
    fn settle(&self, now: &mut Page, anchors: Anchors) {
        let before = now.baseline.clone();
        now.settle(self.commit, anchors);
        if !self.untouched(now) {
            now.baseline = before;
            now.lines_at = Some(self.commit.to_owned());
        }
    }

    /// The page may take this update's work. What was turned down or accepted meanwhile may be part of it, so the next
    /// update starts from there instead.
    fn open(&self, now: &Page) -> Result<(), String> {
        if now.archived.is_some() {
            return Err(ARCHIVED.into());
        }
        if (&now.proposal, &now.rejected) != (&self.read.proposal, &self.read.rejected) {
            return Err(SETTLED.into());
        }
        Ok(())
    }

    /// Whether the change may be saved without asking.
    fn may_save(&self, now: &Page) -> bool {
        self.save && self.untouched(now) && now.owner() == Owner::AutoWiki
    }

    /// What comes of offering `what`: nothing, if the text would stay as it is.
    fn propose(
        self,
        now: &mut Page,
        what: Offered,
        before: Option<String>,
        removed: Vec<Removed>,
    ) -> Outcome {
        let offered = now.propose(Proposal {
            base: now.current().id,
            what,
            reason: self.reason.to_owned(),
            at: self.by.at,
            written: self.written,
            before: before.or_else(|| Some(self.before.to_owned())),
        });
        match offered {
            true => Outcome::Proposed { removed },
            false => Outcome::Unchanged,
        }
    }

    /// Makes or offers `edits`, which start from the text the job read and hold what was pending there.
    pub fn edits(
        self,
        now: &mut Page,
        edits: Edits,
        anchors: Anchors,
        turned_down: usize,
        removed: Vec<Removed>,
    ) -> Result<Outcome, String> {
        self.open(now)?;
        if edits.changes.is_empty() {
            if !self.untouched(now) {
                return Err(EDITED.into());
            }
            now.settle(self.commit, anchors);
            // The edits that waited are part of the answer: none are needed any more.
            if now.pending().is_some() {
                now.proposal = None;
            }
            mark_tried(now, self.read, self.reason);
            return Ok(match turned_down {
                0 => Outcome::Unchanged,
                _ => Outcome::TurnedDown,
            });
        }
        let fits = apply(now.body(), &edits.changes).is_some();
        if !fits || !(self.untouched(now) || self.ids_are_free(now, &edits)) {
            return Err(NO_FIT.into());
        }
        let before = now.drop_stale().then(|| now.baseline.clone()).flatten();
        // First, so the lines that the edits cite anew win.
        self.settle(now, anchors);
        // What a person was asked stays a question.
        if self.may_save(now) && now.pending().is_none() {
            now.proposal = None;
            now.revise(edits, self.reason, self.by, self.written);
            clear_answered(now, &self.read.unanswered);
            return Ok(saved(now, removed));
        }
        let (read, reason) = (self.read, self.reason);
        let outcome = self.propose(now, Offered::Edit(edits), before, removed);
        if matches!(outcome, Outcome::Proposed { .. }) {
            clear_answered(now, &read.unanswered);
        } else {
            mark_tried(now, read, reason);
        }
        Ok(outcome)
    }

    /// The new sources have ids that the page's newer text doesn't use.
    fn ids_are_free(&self, now: &Page, edits: &Edits) -> bool {
        let known = |id: &String| {
            let pending = self.read.pending();
            self.read.sources.contains_key(id)
                || pending.is_some_and(|edits| edits.sources.contains_key(id))
        };
        let free = now.next_source();
        let new = edits.sources.keys().filter(|id| !known(id));
        new.map(|id| id.parse::<u64>())
            .all(|id| id.is_ok_and(|id| id >= free))
    }

    /// Offers to take the page out of the wiki.
    pub fn archive(self, now: &mut Page, anchors: Anchors) -> Result<Outcome, String> {
        self.open(now)?;
        let before = now.drop_stale().then(|| now.baseline.clone()).flatten();
        self.settle(now, anchors);
        Ok(self.propose(now, Offered::Archive, before, Vec::new()))
    }

    /// Replaces the page's whole text, or offers to.
    pub fn whole(self, now: &mut Page, written: WrittenPage) -> Result<Outcome, String> {
        self.open(now)?;
        // What a person was asked stays a question.
        let may_save = self.may_save(now) && (now.pending().is_none() || now.stale());
        if now.body().is_empty() && !may_save {
            return Err("The page is empty, so there is no text to replace.".into());
        }
        let WrittenPage {
            body,
            sources,
            reasons,
            gaps,
            removed,
        } = renumbered(written, now.next_source());
        let before = now.drop_stale().then(|| now.baseline.clone()).flatten();
        now.settle(self.commit, Anchors::default());
        if may_save {
            now.proposal = None;
            let text = Text {
                title: now.title().to_owned(),
                body,
                summary: self.reason.to_owned(),
            };
            now.write(text, self.by, self.written);
            now.sources.extend(sources);
            now.reasons = reasons;
            now.gaps = gaps;
            clear_answered(now, &self.read.unanswered);
            return Ok(saved(now, removed));
        }
        let edits = Edits {
            changes: vec![Change {
                old: now.body().to_owned(),
                new: body,
                pr: None,
                sources: sources.keys().cloned().collect(),
            }],
            sources,
            reasons,
        };
        let answered = self.read.unanswered.clone();
        let outcome = self.propose(now, Offered::Edit(edits), before, removed);
        if matches!(outcome, Outcome::Proposed { .. }) {
            clear_answered(now, &answered);
        }
        Ok(outcome)
    }
}

fn clear_answered(page: &mut Page, answered: &[String]) {
    if answered.is_empty() {
        return;
    }
    let waits = |q: &String| !answered.iter().any(|done| done.eq_ignore_ascii_case(q));
    page.unanswered.retain(waits);
    page.tried.retain(waits);
}

/// An edit job changed nothing, so its questions go on waiting. Only those it was asked about, by `reason`: one added
/// since is still to be looked at.
fn mark_tried(page: &mut Page, read: &Page, reason: &str) {
    let asked = |q: &&String| {
        let read = read.unanswered.iter().any(|old| old.eq_ignore_ascii_case(q));
        read && reason.contains(q.as_str())
    };
    page.tried = page.unanswered.iter().filter(asked).cloned().collect();
}

fn saved(page: &Page, removed: Vec<Removed>) -> Outcome {
    Outcome::Saved {
        revision: page.current().id,
        removed,
    }
}

/// `page` with source ids from `first` on, which its page never had.
fn renumbered(page: WrittenPage, first: u64) -> WrittenPage {
    let places: Vec<&String> = page.sources.keys().collect();
    let id = |old: &str| {
        let at = places.iter().position(|known| *known == old)?;
        Some((first + at as u64).to_string())
    };
    let markers =
        |text: &str| text::map_markers(text, |old| Some(id(old).unwrap_or_else(|| old.to_owned())));
    let or_same = |old: &str| id(old).unwrap_or_else(|| old.to_owned());
    WrittenPage {
        body: text::map_prose(&page.body, &markers),
        reasons: page
            .reasons
            .iter()
            .map(|reason| Reason {
                source: or_same(&reason.source),
                ..reason.clone()
            })
            .collect(),
        removed: page
            .removed
            .iter()
            .map(|r| Removed {
                sentence: markers(&r.sentence),
                instead: markers(&r.instead),
                why: r.why,
            })
            .collect(),
        gaps: page.gaps.clone(),
        sources: page
            .sources
            .iter()
            .map(|(old, source)| (or_same(old), source.clone()))
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{by, change, page, written};
    use super::*;
    use slice_core::wiki::{Lines, Source};
    use std::collections::BTreeMap;

    fn landing(read: &Page) -> Landing<'_> {
        Landing {
            read,
            commit: "c2",
            before: "c1",
            save: true,
            reason: "The timeout is 8 seconds now.",
            by: by("AutoWiki"),
            written: written("c2", &[7]),
        }
    }

    fn edits() -> Edits {
        Edits {
            changes: vec![change("5 seconds", "8 seconds")],
            ..Edits::default()
        }
    }

    fn land(now: &mut Page, read: &Page, edits: Edits) -> Result<Outcome, String> {
        landing(read).edits(now, edits, Anchors::default(), 0, Vec::new())
    }

    fn typed(page: &mut Page, body: &str) {
        let text = Text {
            title: page.title().to_owned(),
            body: body.into(),
            summary: String::new(),
        };
        page.edit(text, by("ana"));
    }

    #[test]
    fn a_page_nobody_touched_is_saved_and_a_persons_gets_a_proposal() {
        let read = page("Ledger", "It waits 5 seconds.\n");
        let mut now = read.clone();
        let outcome = land(&mut now, &read, edits()).unwrap();
        assert!(matches!(outcome, Outcome::Saved { revision: 2, .. }));
        assert_eq!(now.body(), "It waits 8 seconds.\n");
        assert_eq!(now.baseline.as_deref(), Some("c2"));

        let mut read = read;
        typed(&mut read, "Mine. It waits 5 seconds.\n");
        let mut now = read.clone();
        land(&mut now, &read, edits()).unwrap();
        assert_eq!(now.body(), "Mine. It waits 5 seconds.\n");
        assert_eq!(now.proposed_body().unwrap(), "Mine. It waits 8 seconds.\n");
        let proposal = now.proposal.unwrap();
        assert_eq!((proposal.before.as_deref(), proposal.base), (Some("c1"), 2));
    }

    #[test]
    fn a_page_saved_meanwhile_gets_a_proposal_when_the_change_still_fits() {
        let read = page("Ledger", "It waits 5 seconds.\n");
        let mut now = read.clone();
        typed(&mut now, "It waits 5 seconds. Ask Ben.\n");
        land(&mut now, &read, edits()).unwrap();
        assert_eq!(now.body(), "It waits 5 seconds. Ask Ben.\n");
        assert!(now.proposed_body().unwrap().contains("8 seconds. Ask Ben."));
        assert_eq!(now.baseline, read.baseline, "nobody judged the new text");
        let none = land(&mut now.clone(), &read, Edits::default());
        assert_eq!(none, Err(SETTLED.into()));
        let mut now = read.clone();
        typed(&mut now, "It waits 5 seconds. Ask Ben.\n");
        let none = land(&mut now, &read, Edits::default());
        assert_eq!(none, Err(EDITED.into()));

        for body in ["It waits.\n", "5 seconds, then 5 seconds.\n"] {
            let mut now = read.clone();
            typed(&mut now, body);
            let before = now.clone();
            assert_eq!(land(&mut now, &read, edits()), Err(NO_FIT.into()));
            assert_eq!(now, before, "with its baseline");
        }
    }

    #[test]
    fn a_page_saved_meanwhile_has_its_lines_where_its_proposal_was_made() {
        let line = |hash: &str, commit: &str| {
            Source::Code(Lines {
                path: "a.rs".into(),
                start: 3,
                end: 3,
                hash: hash.into(),
                commit: commit.into(),
            })
        };
        let mut read = page("Ledger", "It waits 5 seconds[^1].\n");
        read.sources.insert("1".into(), line("five", "c1"));
        let mut now = read.clone();
        typed(&mut now, "It waits 5 seconds[^1]. Ask Ben.\n");
        let mut edits = edits();
        edits.changes[0].sources = vec!["1".into()];
        let moved = Anchors {
            sources: BTreeMap::from([("1".into(), line("eight", "c2"))]),
            reasons: Vec::new(),
        };
        landing(&read)
            .edits(&mut now, edits, moved, 0, Vec::new())
            .unwrap();
        assert_eq!(now.sources["1"], line("eight", "c2"));
        assert_eq!(now.baseline, read.baseline, "nobody judged the new text");
        let seen = now.proposal.clone().unwrap();
        assert!(now.reject(&seen, None, "ana", 9));
        assert_eq!(now.rejected[0].cited, [line("eight", "c2")]);
    }

    #[test]
    fn a_proposal_answered_meanwhile_isnt_brought_back() {
        let mut read = page("Ledger", "It waits 5 seconds.\n");
        typed(&mut read, "Mine. It waits 5 seconds.\n");
        let first = read.clone();
        land(&mut read, &first, edits()).unwrap();
        let seen = read.proposal.clone().unwrap();
        let mut more = edits();
        more.changes.push(change("Mine.", "Mine!"));

        let mut rejected = read.clone();
        rejected.reject(&seen, None, "ana", 9);
        let mut accepted = read.clone();
        accepted.accept(&seen, by("ana"));
        for mut now in [rejected, accepted] {
            let before = now.clone();
            assert_eq!(land(&mut now, &read, more.clone()), Err(SETTLED.into()));
            assert_eq!(now, before);
        }
        // Nobody answered: the one proposal is revised, and still knows where it began.
        let mut now = read.clone();
        land(&mut now, &read, more).unwrap();
        assert_eq!(now.proposal.as_ref().unwrap().before.as_deref(), Some("c1"));
        assert_eq!(now.proposed_body().unwrap(), "Mine! It waits 8 seconds.\n");
        // None of it is needed any more.
        let read = now.clone();
        land(&mut now, &read, Edits::default()).unwrap();
        assert_eq!(now.proposal, None);
        assert_eq!(now.body(), "Mine. It waits 5 seconds.\n");
    }

    #[test]
    fn a_new_source_never_takes_an_id_that_was_typed_meanwhile() {
        let read = page("Ledger", "It waits 5 seconds.\n");
        let mut cited = edits();
        cited.changes[0].new = "8 seconds[^1]".into();
        let source = Source::PullRequest { number: 7 };
        cited.sources.insert("1".into(), source);
        let mut now = read.clone();
        typed(&mut now, "It waits 5 seconds. See[^1].\n");
        assert_eq!(land(&mut now, &read, cited), Err(NO_FIT.into()));
    }

    #[test]
    fn a_rebuild_replaces_the_whole_text_with_ids_of_its_own() {
        let new = || WrittenPage {
            body: "New[^1]. `[^1]`\n\n```\n[^1]\n```\n".into(),
            sources: BTreeMap::from([("1".into(), Source::PullRequest { number: 7 })]),
            reasons: Vec::new(),
            gaps: Vec::new(),
            removed: Vec::new(),
        };
        let mut read = page("Ledger", "Old[^3].\n");
        read.sources
            .insert("3".into(), Source::PullRequest { number: 3 });
        let mut now = read.clone();
        landing(&read).whole(&mut now, new()).unwrap();
        assert_eq!(now.body(), "New[^4]. `[^1]`\n\n```\n[^1]\n```\n");
        assert!(now.sources.contains_key("3") && now.sources.contains_key("4"));

        // A change that waits for a person becomes this one.
        let mut asked = read.clone();
        let first = Landing {
            save: false,
            ..landing(&read)
        };
        let old = Edits {
            changes: vec![change("Old", "Older")],
            ..Edits::default()
        };
        first
            .edits(&mut asked, old, Anchors::default(), 0, Vec::new())
            .unwrap();
        let mut now = asked.clone();
        landing(&asked).whole(&mut now, new()).unwrap();
        assert_eq!(now.body(), "Old[^3].\n");
        assert!(now.proposed_body().unwrap().starts_with("New[^4]"));

        typed(&mut read, "Mine.\n");
        let mut now = read.clone();
        landing(&read).whole(&mut now, new()).unwrap();
        assert_eq!(now.body(), "Mine.\n");
        assert!(now.proposed_body().unwrap().starts_with("New[^4]"));
        typed(&mut read, "");
        let mut now = read.clone();
        assert!(landing(&read).whole(&mut now, new()).is_err());
    }

    #[test]
    fn a_second_proposal_over_a_save_is_refused_where_its_lines_stand() {
        let line = |hash: &str, commit: &str| {
            Source::Code(Lines {
                path: "a.rs".into(),
                start: 3,
                end: 3,
                hash: hash.into(),
                commit: commit.into(),
            })
        };
        let mut read = page("Ledger", "It waits 5 seconds[^1].\n");
        read.sources.insert("1".into(), line("five", "c1"));
        typed(&mut read, "Mine. It waits 5 seconds[^1].\n");
        let update = |now: &mut Page, read: &Page, to: &str, before: &str, says: &str| {
            let mut edits = edits();
            edits.changes[0] = change("5 seconds", says);
            edits.changes[0].sources = vec!["1".into()];
            let moved = Anchors {
                sources: BTreeMap::from([("1".into(), line(says, to))]),
                reasons: Vec::new(),
            };
            Landing { commit: to, before, written: written(to, &[7]), ..landing(read) }
                .edits(now, edits, moved, 0, Vec::new())
                .unwrap()
        };
        let mut now = read.clone();
        update(&mut now, &read, "c2", "c1", "8 seconds");
        let read = now.clone();
        typed(&mut now, "Mine. It waits 5 seconds[^1]. Ask Ben.\n");
        update(&mut now, &read, "c3", "c2", "9 seconds");
        let seen = now.proposal.clone().unwrap();
        assert!(now.reject(&seen, None, "ana", 9));
        assert_eq!(now.rejected[0].cited, [line("9 seconds", "c3")]);
    }
}
