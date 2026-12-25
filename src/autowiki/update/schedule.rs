//! When Slice may start an update by itself. Pure: what is on disk and the time give the answer.

use super::Settings;
use crate::autowiki::record::UpdateRecord;
use slice_core::wiki::merged::{Merged, MergedPr};
use slice_core::wiki::setup::Updates as When;

/// How long merges are gathered into one update.
const GROUP: u64 = 10 * 60;
const DAY: u64 = 24 * 60 * 60;

/// What the choice rests on. Times are Unix seconds.
pub struct Moment<'a> {
    pub settings: &'a Settings,
    pub paused: bool,
    /// Newest first.
    pub past: &'a [(u32, UpdateRecord)],
    /// The highest number a run has had.
    pub newest: u32,
    /// When Slice started an update without being asked.
    pub unasked: &'a [u64],
    /// What merged since the commit the wiki is at.
    pub waiting: Option<&'a Merged>,
    /// When this window first saw something in `waiting` that no update covers.
    pub noticed: Option<u64>,
    pub now: u64,
}

impl Moment<'_> {
    /// When an update may start without being asked. `None`: not until something merges or a person asks.
    pub fn due(&self) -> Option<u64> {
        let period = match self.settings.when {
            _ if self.paused => return None,
            When::Manual => return None,
            When::AfterMerges => 0,
            When::Daily => DAY,
            When::Weekly => 7 * DAY,
        };
        let start = if unfinished_rebuild(self.past, self.newest).is_some() {
            return None;
        } else if interrupted(self.past, self.newest).is_some() {
            self.now
        } else {
            let noticed = self.noticed.unwrap_or(self.now);
            let merges = uncovered(self.past, self.waiting).map(|pr| pr.merged_at);
            let unread = unread(self.past, self.waiting).then_some(noticed);
            // By this computer's clock when it is behind GitHub's.
            let first = merges.min().or(unread)?.min(noticed);
            let last = self.started_within(period).max();
            (first + GROUP).max(last.map_or(0, |at| at + period))
        };
        let mut today: Vec<u64> = self.started_within(DAY).collect();
        today.sort_unstable_by(|a, b| b.cmp(a));
        let limit = self.settings.limits.updates_per_day.max(1) as usize;
        let free = today.get(limit - 1).map_or(0, |at| at + DAY);
        Some(start.max(free))
    }

    /// The unasked starts less than `period` ago. One in the future counts too, since the clock may have been set back.
    /// One further ahead than `period` doesn't: it would block updates until the clock gets there.
    fn started_within(&self, period: u64) -> impl Iterator<Item = u64> {
        let now = self.now;
        let within = move |at: &u64| at.abs_diff(now) < period;
        self.unasked.iter().copied().filter(within)
    }
}

/// It ended without a reason: Slice was closed, or died.
fn cut_off(record: &UpdateRecord) -> bool {
    record.finished.is_none() && record.stopped.is_none() && record.waits.is_none()
}

/// The newest update, when it was cut off and Slice may go on with it: `newest`, the highest number a run has had, is
/// its own.
pub fn interrupted(past: &[(u32, UpdateRecord)], newest: u32) -> Option<u32> {
    let (n, record) = past.first()?;
    (cut_off(record) && !record.rebuild && *n == newest).then_some(*n)
}

/// The newest update, when it is a rebuild that isn't finished, however it ended. Only a person goes on with it, and
/// until then no other update takes its place by itself.
pub fn unfinished_rebuild(past: &[(u32, UpdateRecord)], newest: u32) -> Option<u32> {
    let (n, record) = past.first()?;
    (record.rebuild && record.finished.is_none() && *n == newest).then_some(*n)
}

/// Something in `waiting` is no update's yet.
pub fn fresh(past: &[(u32, UpdateRecord)], waiting: Option<&Merged>) -> bool {
    uncovered(past, waiting).next().is_some() || unread(past, waiting)
}

/// More merged than Slice reads, and no update has tried to get to its end: there may be newer PRs than `waiting` has.
fn unread(past: &[(u32, UpdateRecord)], waiting: Option<&Merged>) -> bool {
    let tried = |to: &str| past.iter().any(|(_, record)| record.commit == to);
    waiting.is_some_and(|merged| merged.cut && !tried(&merged.to))
}

/// The merged PRs of `waiting` that no update has tried to cover, however it ended. One that was cut off and isn't gone
/// on with didn't.
fn uncovered<'a>(
    past: &'a [(u32, UpdateRecord)],
    waiting: Option<&'a Merged>,
) -> impl Iterator<Item = &'a MergedPr> {
    let tried = |pr: &&MergedPr| {
        let covers = |(_, record): &(u32, UpdateRecord)| {
            !cut_off(record) && record.prs.iter().any(|(number, _)| *number == pr.number)
        };
        !past.iter().any(covers)
    };
    waiting.into_iter().flat_map(|m| &m.prs).filter(tried)
}

#[cfg(test)]
mod tests {
    use super::super::tests::{merged, record};
    use super::*;
    use slice_core::wiki::judge::Judged;
    use slice_core::wiki::setup::Limits;

    const NOW: u64 = 1_800_000_000;
    const HOUR: u64 = 3600;

    struct Case {
        when: When,
        paused: bool,
        past: Vec<(u32, UpdateRecord)>,
        unasked: Vec<u64>,
        merged: Vec<(u32, u64)>,
        noticed: Option<u64>,
        per_day: u32,
    }

    impl Default for Case {
        fn default() -> Case {
            Case {
                when: When::AfterMerges,
                paused: false,
                past: Vec::new(),
                unasked: Vec::new(),
                merged: vec![(1, NOW - 60)],
                noticed: Some(NOW),
                per_day: 6,
            }
        }
    }

    impl Case {
        fn due(self) -> Option<u64> {
            let settings = Settings {
                when: self.when,
                limits: Limits {
                    updates_per_day: self.per_day,
                    ..Limits::default()
                },
                ..Settings::default()
            };
            let waiting = merged("a", "b", &self.merged);
            Moment {
                settings: &settings,
                paused: self.paused,
                past: &self.past,
                newest: 7,
                unasked: &self.unasked,
                waiting: Some(&waiting),
                noticed: self.noticed,
                now: NOW,
            }
            .due()
        }
    }

    fn covering(prs: &[u32]) -> UpdateRecord {
        UpdateRecord {
            prs: prs.iter().map(|n| (*n, String::new())).collect(),
            finished: Some(NOW - 5),
            ..record(NOW - 10)
        }
    }

    #[test]
    fn merges_are_grouped_from_the_oldest_one_no_update_covers() {
        let due = |merged: &[(u32, u64)], past| {
            Case {
                merged: merged.to_vec(),
                past,
                ..Case::default()
            }
            .due()
        };
        assert_eq!(due(&[(1, NOW - 60)], vec![]), Some(NOW + 9 * 60));
        assert_eq!(
            due(&[(1, NOW - 500), (2, NOW - 60)], vec![]),
            Some(NOW + 100)
        );
        assert!(due(&[(1, NOW - 9 * HOUR), (2, NOW - 60)], vec![]) < Some(NOW));
        assert_eq!(due(&[], vec![]), None, "only direct pushes, or nothing");
        assert_eq!(due(&[(1, NOW - 60)], vec![(3, covering(&[1]))]), None);
        let older = vec![(4, covering(&[])), (3, covering(&[1]))];
        assert_eq!(
            due(&[(1, NOW - 9 * HOUR), (2, NOW - 60)], older),
            Some(NOW + 9 * 60)
        );
        // GitHub's clock is ahead of this computer's.
        assert_eq!(due(&[(1, NOW + 90 * DAY)], vec![]), Some(NOW + GROUP));
    }

    #[test]
    fn a_failed_or_stopped_update_covers_its_merges_and_an_interrupted_one_goes_on() {
        let stopped = UpdateRecord {
            finished: None,
            stopped: Some("Over the limit.".into()),
            ..covering(&[1])
        };
        let waits = UpdateRecord {
            finished: None,
            waits: Some(Judged {
                pages: vec![],
                create: vec![],
                questions: vec![],
            }),
            ..covering(&[1])
        };
        let cut_off = UpdateRecord {
            finished: None,
            ..covering(&[1])
        };
        for (record, due) in [(stopped, None), (waits, None), (cut_off.clone(), Some(NOW))] {
            let past = vec![(7, record)];
            assert_eq!(
                Case {
                    past,
                    ..Case::default()
                }
                .due(),
                due
            );
        }
        // A rebuild waits for a person, and so do the merges.
        let rebuild = |stopped: Option<&str>| {
            let record = UpdateRecord {
                rebuild: true,
                stopped: stopped.map(str::to_owned),
                ..cut_off.clone()
            };
            vec![(7, record)]
        };
        let old = vec![(6, cut_off.clone())];
        for (past, due) in [
            (rebuild(None), None),
            (rebuild(Some("You stopped it.")), None),
            (old, Some(NOW + 9 * 60)),
        ] {
            let case = Case {
                past,
                ..Case::default()
            };
            assert_eq!(case.due(), due);
        }
        for (when, paused) in [(When::Manual, false), (When::Daily, true)] {
            let past = vec![(7, cut_off.clone())];
            let case = Case {
                past,
                when,
                paused,
                ..Case::default()
            };
            assert_eq!(case.due(), None);
        }
    }

    #[test]
    fn a_day_or_a_week_counts_from_the_last_automatic_update() {
        let due = |when, unasked: &[u64]| {
            Case {
                when,
                unasked: unasked.to_vec(),
                merged: vec![(1, NOW - HOUR)],
                ..Case::default()
            }
            .due()
        };
        let grouped = Some(NOW - HOUR + GROUP);
        for when in [When::Daily, When::Weekly] {
            assert_eq!(due(when, &[]), grouped);
            assert_eq!(due(when, &[NOW - 8 * DAY]), grouped);
        }
        assert_eq!(due(When::Daily, &[NOW - 2 * HOUR]), Some(NOW + 22 * HOUR));
        assert_eq!(
            due(When::Weekly, &[NOW - 2 * DAY, NOW - 9 * DAY]),
            Some(NOW + 5 * DAY)
        );
        assert_eq!(due(When::Manual, &[]), None);
    }

    #[test]
    fn the_days_limit_counts_starts_and_a_clock_set_back_neither_unlocks_nor_blocks_it() {
        let due = |unasked: Vec<u64>| {
            Case {
                unasked,
                per_day: 2,
                merged: vec![(1, NOW - HOUR)],
                ..Case::default()
            }
            .due()
        };
        let free = Some(NOW - HOUR + GROUP);
        assert_eq!(due(vec![NOW - HOUR]), free);
        assert_eq!(due(vec![NOW - 5 * HOUR, NOW - HOUR]), Some(NOW + 19 * HOUR));
        assert_eq!(due(vec![NOW - 25 * HOUR, NOW - HOUR]), free);
        // Set back by five hours, then by a year.
        assert_eq!(
            due(vec![NOW + 4 * HOUR, NOW + 2 * HOUR]),
            Some(NOW + 26 * HOUR)
        );
        assert_eq!(due(vec![NOW + 365 * DAY, NOW + 365 * DAY]), free);
    }
}
