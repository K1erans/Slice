//! Scenes of a wiki that updates keep current: the Updates list, and pages in every state an update leaves them in.

use rune::TextEdit;
use slice_core::wiki::setup::Updates as When;
use slice_core::wiki::{Change, Declined, Edits, Offered, PageId, Source};

use super::super::editor::Editor;
use super::super::sources::GitHub;
use super::super::{Confirm, Mode, open_page, proposal, setup};
use crate::autowiki::first::First;
use crate::autowiki::now;
use crate::autowiki::record::{Outcome, UpdateRecord};
use crate::autowiki::update::{Block, Stage, Updates};
use crate::mock_autowiki::{self as mock, updates as sample};
use crate::state::State;

/// The demo wiki, current but for the proposal on Getting started, with page `open` on show.
pub fn kept(s: &mut State, open: PageId) {
    setup::scene_start(s);
    let at = now();
    s.autowiki.first = First::None;
    s.autowiki.pages = sample::kept(at);
    s.autowiki.updates = sample::updates(at);
    s.autowiki_ui.last_run = Some(Some(Box::new(mock::record(at - 21 * 24 * 60 * 60, 13))));
    s.autowiki_ui.reader.github = GitHub::Read(Some("acme/payments-api".into()));
    open_page(s, open);
}

fn updates(s: &mut State, change: impl FnOnce(&mut Updates)) {
    kept(s, sample::GETTING_STARTED);
    change(&mut s.autowiki.updates);
    s.autowiki_ui.mode = Mode::Updates;
}

pub fn scene_list(s: &mut State) {
    updates(s, |_| {});
}

/// Nothing merged and nothing to settle.
pub fn scene_nothing_waits(s: &mut State) {
    updates(s, |u| u.offers.clear());
    s.autowiki.pages[1].proposal = None;
}

/// An update looked for an answer to an added question and changed nothing.
pub fn scene_tried(s: &mut State) {
    scene_nothing_waits(s);
    let page = &mut s.autowiki.pages[1];
    page.unanswered = vec!["Who may change the ledger?".into()];
    page.tried = page.unanswered.clone();
}

/// The repository's inbox isn't connected, so nobody knows what merged.
pub fn scene_not_connected(s: &mut State) {
    updates(s, |u| u.waiting = None);
    s.autowiki_ui.sample_runner = None;
}

/// Connected, before the first look.
pub fn scene_checking(s: &mut State) {
    updates(s, |u| u.waiting = None);
}

/// Slice was closed during a rebuild.
pub fn scene_rebuild_stopped(s: &mut State) {
    updates(s, |u| {
        let mut record = sample::over_limit(now());
        (record.rebuild, record.asked, record.waits) = (true, true, None);
        record.prs.clear();
        for page in &mut record.pages {
            page.listed.clear();
            page.reason.clear();
        }
        for page in &mut record.pages[..3] {
            page.outcome = Outcome::Saved {
                revision: 2,
                removed: Vec::new(),
            };
        }
        u.past.insert(0, (5, record));
    });
}

pub fn scene_due(s: &mut State) {
    updates(s, |u| u.due = Some(now() + 8 * 60 - 20));
    behind(s);
}

/// Merges wait for a person: the wiki updates only when asked.
pub fn scene_waiting(s: &mut State) {
    updates(s, |u| u.settings.when = When::Manual);
    behind(s);
}

fn behind(s: &mut State) {
    s.autowiki.updates.waiting = Some(sample::waiting(now()));
}

pub fn scene_running(s: &mut State) {
    updates(s, |u| u.running = Some(Box::new(sample::running(now()))));
    behind(s);
}

pub fn scene_over_limit(s: &mut State) {
    updates(s, |u| u.past.insert(0, (5, sample::over_limit(now()))));
}

pub fn scene_blocked(s: &mut State) {
    let why = "GitHub can't be reached: the connection timed out";
    updates(s, |u| u.blocked = Some(Block::Trouble(why.into())));
}

pub fn scene_rewritten(s: &mut State) {
    updates(s, |u| u.blocked = Some(Block::Rewritten));
}

pub fn scene_rebuild(s: &mut State) {
    scene_rewritten(s);
    s.autowiki_ui.confirm = Some(Confirm::Rebuild);
}

pub fn scene_paused(s: &mut State) {
    updates(s, |u| {
        u.waiting = Some(sample::merged(&sample::WAITING[..1], now()));
        if let Some(done) = &mut u.processed {
            done.paused = true;
        }
    });
}

pub fn scene_stopped(s: &mut State) {
    updates(s, |u| {
        let mut record: UpdateRecord = sample::running(now()).record;
        record.stopped = Some("Claude Code reached its usage limit, which resets at 18:00".into());
        u.past.insert(0, (5, record));
    });
}

pub fn scene_empty(s: &mut State) {
    updates(s, |u| u.past.clear());
}

/// The update with a failure, a removed sentence and a page it offers to add.
pub fn scene_update_failed(s: &mut State) {
    updates(s, |u| {
        u.past.remove(0);
    });
}

pub fn scene_elsewhere(s: &mut State) {
    updates(s, |u| u.elsewhere = true);
}

/// With the settings open where they don't fit beside the list.
pub fn scene_settings(s: &mut State) {
    updates(s, |_| {});
    s.autowiki_ui.updates.settings_open = true;
}

pub fn scene_current(s: &mut State) {
    kept(s, sample::LEDGER);
}

pub fn scene_behind(s: &mut State) {
    kept(s, sample::ARCHITECTURE);
    s.autowiki.updates.due = Some(now() + 8 * 60 - 20);
    behind(s);
}

/// A pull request changed its sources, and so did commits pushed without one.
pub fn scene_behind_direct(s: &mut State) {
    kept(s, sample::ARCHITECTURE);
    let mut merged = sample::pushed(now());
    merged.prs = sample::waiting(now()).prs;
    merged.prs.truncate(1);
    s.autowiki.updates.waiting = Some(merged);
}

pub fn scene_failed(s: &mut State) {
    kept(s, sample::RUNBOOK);
    // The update before the last failed on it, so it is still where that one found it.
    s.autowiki.pages[7].baseline = Some(sample::THEN_AT.into());
}

pub fn scene_updating(s: &mut State) {
    kept(s, sample::LEDGER);
    s.autowiki.updates.running = Some(Box::new(sample::running(now())));
    s.autowiki.updates.running.as_mut().unwrap().stage = Stage::Editing;
    behind(s);
}

pub fn scene_proposal(s: &mut State) {
    kept(s, sample::GETTING_STARTED);
}

/// Two pull requests want changes on one page.
pub fn scene_proposal_several(s: &mut State) {
    kept(s, sample::GETTING_STARTED);
    s.autowiki.updates.waiting = Some(sample::merged(&sample::WAITING, now()));
    sample::several(&mut s.autowiki.pages[1], now());
}

/// Several paragraphs of prose, each changed in more than one place.
pub fn scene_proposal_long(s: &mut State) {
    const GIVES_UP: [&str; 2] = [
        "The ledger client gives up after 5 seconds because the dashboard shows an error at 10, which leaves room for one retry before a merchant sees anything. A call that times out is not retried: the ledger may have booked it already, and the nightly sweeper finds those by their idempotency key and settles them before the morning report.",
        "The ledger client gives up after 8 seconds because the dashboard shows an error at 10, which leaves room for one retry before a merchant sees anything. A call that times out is retried twice with the same idempotency key, so a call the ledger booked already is not booked again.",
    ];
    const NIGHT: [&str; 2] = [
        "The sweeper runs at 02:00 UTC and looks at every intent that has been pending for more than an hour.",
        "Nothing runs at night any more. An intent that has been pending for more than an hour is a bug: look at the client's log first.",
    ];
    const SAME: &str = "Refunds go through the same client. They run in batches of 50, and a batch that fails goes back in the queue whole.";
    let body = format!(
        "## Timeouts\n\n{}\n\n{SAME}\n\n## At night\n\nAsk in #payments-dev before you raise a limit.\n\n{}\n\n{SAME}\n",
        GIVES_UP[0], NIGHT[0]
    );
    kept(s, sample::GETTING_STARTED);
    let p = &mut s.autowiki.pages[1];
    if let Some(newest) = p.revisions.last_mut() {
        newest.body = body;
    }
    let change = |[old, new]: [&str; 2]| Change {
        old: old.into(),
        new: new.into(),
        pr: Some(1524),
        sources: Vec::new(),
    };
    let edits = Edits {
        changes: [GIVES_UP, NIGHT].map(change).into(),
        ..Edits::default()
    };
    let reason = "The ledger client retries timeouts now, and the nightly sweeper that covered for it is gone.";
    p.proposal = None;
    let offer = sample::proposal(p, Offered::Edit(edits), reason, &[1524], now());
    p.propose(offer);
}

pub fn scene_proposal_reject(s: &mut State) {
    kept(s, sample::GETTING_STARTED);
    let why = TextEdit::new("The stub still answers within 5 seconds");
    s.autowiki_ui.asking = proposal::Asking::rejecting(sample::GETTING_STARTED, why);
}

pub fn scene_proposal_edit(s: &mut State) {
    kept(s, sample::GETTING_STARTED);
    s.autowiki_ui.editor = Editor::proposed(&s.autowiki.pages[1]);
}

pub fn scene_proposal_archive(s: &mut State) {
    kept(s, sample::RUNBOOK);
    s.autowiki.updates.waiting = Some(sample::merged(&sample::WAITING, now()));
    sample::to_archive(&mut s.autowiki.pages[7], now());
}

pub fn scene_proposed_page(s: &mut State) {
    kept(s, sample::OFFER);
}

/// Right after **Reject**: the page stays on show.
pub fn scene_proposed_page_rejected(s: &mut State) {
    kept(s, sample::OFFER);
    s.autowiki.updates.offers[0].declined = Some(Declined {
        why: Some("The Refunds page covers it".into()),
        by: "kk".into(),
        at: now(),
    });
}

pub fn scene_archived(s: &mut State) {
    kept(s, sample::RUNBOOK);
    sample::archive(&mut s.autowiki.pages[7], now());
    open_page(s, sample::RUNBOOK);
}

/// The pull request beside the revision that came of it.
pub fn scene_history(s: &mut State) {
    kept(s, sample::LEDGER);
    s.autowiki_ui.mode = Mode::History;
}

/// Forty pages in every state, with long titles and reasons.
pub fn scene_many(s: &mut State) {
    kept(s, sample::GETTING_STARTED);
    let long = "How the settlement worker reconciles partially captured payments with the nightly ledger export";
    let base = s.autowiki.pages[2].clone();
    let path = |i: u64| format!("src/settlement/{i}.ts");
    for i in 0..32u64 {
        let mut p = base.clone();
        p.id = PageId(200 + i);
        p.order = 10 + i as u32;
        p.revisions[0].title = format!("{long} {i}");
        for source in p.sources.values_mut() {
            if let Source::Code(lines) | Source::Document(lines) = source {
                lines.path = path(i);
            }
        }
        if i % 8 == 2 {
            sample::to_archive(&mut p, now());
        }
        s.autowiki.pages.push(p);
    }
    if let Some((_, record)) = s.autowiki.updates.past.first_mut() {
        let row = record.pages[0].clone();
        record.pages = (0..40u64)
            .map(|i| {
                let mut row = row.clone();
                row.id = PageId(200 + i);
                row.title = format!("{long} {i}");
                row.reason = format!("{long}. ").repeat(5);
                if i % 4 == 0 {
                    let why = format!("{long}. ").repeat(6);
                    row.outcome = Outcome::Failed { why };
                }
                row
            })
            .collect();
        record.prs = (1500..1540).map(|n| (n, long.repeat(2))).collect();
    }
    // Every fourth page is behind, each by more merges than the one before.
    let prs: Vec<(u32, &str)> = (1500..1532).map(|n| (n, long)).collect();
    let mut waiting = sample::merged(&prs, now());
    for (first, pr) in (0..).zip(&mut waiting.prs) {
        let touched = (0..32).filter(|i| i % 4 == 1 && *i > first);
        pr.files = touched.map(path).collect();
    }
    s.autowiki.updates.waiting = Some(waiting);
    open_page(s, PageId(200));
}
