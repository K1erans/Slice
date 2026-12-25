//! The demo wiki of payments-api after a few updates, for scenes and tests. The newest is the worked example: pull
//! request #1524 raised the ledger timeout, one page was saved, one got a proposal, one was right as it was, and the
//! rest weren't touched.

use std::collections::BTreeMap;

use slice_core::harness::Harness;
use slice_core::job::Usage;
use slice_core::wiki::judge::{Check, Judged, PageCheck, Why};
use slice_core::wiki::merged::{DirectCommit, Merged, MergedPr};
use slice_core::wiki::plan::{JobKind, JobUse};
use slice_core::wiki::proposal::{Anchors, Archived, Edits};
use slice_core::wiki::write::{Removed, RemovedWhy};
use slice_core::wiki::{
    Change, Lines, NewPage, Offered, Origin, Page, PageId, Proposal, Signed, Source, Text, Written,
};

use super::{COMMIT, edit, pages, runner};
use crate::autowiki::Processed;
use crate::autowiki::record::{Created, Outcome, PageUpdate, UpdateRecord};
use crate::autowiki::update::{Running, Stage, Updates};

const MIN: u64 = 60;
const HOUR: u64 = 60 * MIN;
const DAY: u64 = 24 * HOUR;

/// Where the wiki stands after the worked example, and where the update before it left it.
pub const NOW_AT: &str = "7c90e2f41ab35d6e8f20c4b1d9a7e6533f1b2c08";
pub const THEN_AT: &str = "3fd81b6a90cc27e45b1e8d7a2f60c953e4a1b7d2";

pub const GETTING_STARTED: PageId = PageId(2);
pub const ARCHITECTURE: PageId = PageId(3);
pub const LEDGER: PageId = PageId(4);
pub const IDEMPOTENCY: PageId = PageId(5);
pub const RELEASE: PageId = PageId(6);
pub const RUNBOOK: PageId = PageId(8);
/// The page AutoWiki offers to add.
pub const OFFER: PageId = PageId(21);

pub const TIMEOUT: (u32, &str) = (1524, "Raise the ledger timeout to 8 seconds");
const REASON: &str = "The default ledger timeout is 8 seconds now, not 5.";

fn auto(at: u64) -> Signed {
    Signed {
        name: "AutoWiki".into(),
        initials: "AW".into(),
        at,
    }
}

pub fn by(prs: &[u32]) -> Written {
    Written {
        prs: prs.to_vec(),
        commit: NOW_AT.into(),
        tool: Harness::Claude,
        model: None,
    }
}

fn code(path: &str, start: u32, end: u32) -> Source {
    Source::Code(Lines {
        path: path.into(),
        start,
        end,
        hash: String::new(),
        commit: NOW_AT.into(),
    })
}

fn swap(old: &str, new: &str, pr: u32, source: &str) -> Change {
    Change {
        old: old.into(),
        new: new.into(),
        pr: Some(pr),
        sources: vec![source.into()],
    }
}

pub fn proposal(p: &Page, what: Offered, reason: &str, prs: &[u32], at: u64) -> Proposal {
    Proposal {
        base: p.current().id,
        what,
        reason: reason.into(),
        written: by(prs),
        before: Some(THEN_AT.into()),
        at,
    }
}

/// The demo's pages as AutoWiki wrote them, sam's edit to Getting started, and what the worked example did.
pub fn kept(now: u64) -> Vec<Page> {
    let finished = now - 12 * MIN;
    let mut out: Vec<Page> = pages(now).into_iter().map(|p| managed(p, now)).collect();
    let page = |id: PageId| move |p: &&mut Page| p.id == id;
    if let Some(p) = out.iter_mut().find(page(LEDGER)) {
        let edits = Edits {
            changes: vec![
                swap(
                    ".positive().default(5000)",
                    ".positive().default(8000)",
                    TIMEOUT.0,
                    "1",
                ),
                swap(
                    "which run slower. It is new in **v2.32.0**.",
                    "which run slower. It is new in **v2.32.0**. The default is 8 seconds because larger refund batches were timing out at 5.[^2]",
                    TIMEOUT.0,
                    "2",
                ),
            ],
            sources: [("2".to_owned(), Source::PullRequest { number: TIMEOUT.0 })].into(),
            reasons: Vec::new(),
        };
        assert!(
            p.revise(edits, REASON, auto(finished), by(&[TIMEOUT.0])),
            "mock edits fit their page"
        );
    }
    if let Some(p) = out.iter_mut().find(page(GETTING_STARTED)) {
        let text = Text {
            title: p.title().to_owned(),
            body: edit(
                p.body(),
                "\n\n## Configuration",
                "\n\nTo test refunds locally, seed the stub with `pnpm seed:refunds` first.\n\n## Configuration",
            ),
            summary: "Say how to test refunds locally".into(),
        };
        let sam = Signed {
            name: "sam".into(),
            initials: "SM".into(),
            at: now - 2 * DAY,
        };
        p.edit(text, sam);
        let row =
            |n: &str| format!("| `LEDGER_TIMEOUT_MS` | `{n}` | Timeout for each ledger call |");
        let edits = Edits {
            changes: vec![swap(&row("5000"), &row("8000"), TIMEOUT.0, "1")],
            sources: BTreeMap::new(),
            reasons: Vec::new(),
        };
        let offer = proposal(p, Offered::Edit(edits), REASON, &[TIMEOUT.0], finished);
        assert!(p.proposed_body().is_none());
        p.propose(offer);
        assert!(!p.stale(), "mock changes fit their page");
    }
    out
}

/// A demo page as if AutoWiki wrote its newest text three weeks ago, with a source for the scenes to show.
fn managed(p: Page, now: u64) -> Page {
    let (path, mark) = match p.id {
        GETTING_STARTED => ("src/config/ledger.ts", "The ones you'll touch most:"),
        LEDGER => (
            "src/config/ledger.ts",
            "reads the environment once, at startup:",
        ),
        ARCHITECTURE => (
            "src/ledger/client.ts",
            "so timeouts and retries live in one place:",
        ),
        IDEMPOTENCY => (
            "src/idempotency/store.ts",
            "Keys live in Postgres for 24 hours:",
        ),
        RUNBOOK => (
            "src/refunds/sweeper.ts",
            "If rows come back, the nightly sweeper probably didn't run. Run it again:",
        ),
        _ => ("README.md", ""),
    };
    let cited = !mark.is_empty();
    let body = if cited {
        edit(p.body(), mark, &format!("{mark}[^1]"))
    } else {
        p.body().to_owned()
    };
    let text = Text {
        title: p.title().to_owned(),
        body,
        summary: format!("Write {}", p.title()),
    };
    let origin = Origin::AutoWiki(Written {
        prs: Vec::new(),
        commit: COMMIT.into(),
        tool: Harness::Claude,
        model: None,
    });
    let mut out = Page::new(p.id, &p.group, p.order, text, auto(now - 21 * DAY), origin);
    out.baseline = Some(NOW_AT.into());
    if cited {
        out.sources = [("1".to_owned(), code(path, 4, 19))].into();
    }
    out
}

/// Two pull requests want changes on Getting started.
pub fn several(p: &mut Page, now: u64) {
    let row = |n: &str| format!("| `LEDGER_TIMEOUT_MS` | `{n}` | Timeout for each ledger call |");
    let edits = Edits {
        changes: vec![
            swap(
                "2. Copy the example environment and set `LEDGER_URL`.",
                "2. Copy the example environment. `LEDGER_URL` points at the stub already.",
                1531,
                "1",
            ),
            swap(&row("5000"), &row("8000"), TIMEOUT.0, "1"),
            swap(
                "| `LEDGER_RETRIES` | `2` | Retries on 503 before giving up |",
                "| `LEDGER_RETRIES` | `3` | Retries on 503 and on timeouts before giving up |",
                1531,
                "1",
            ),
        ],
        sources: BTreeMap::new(),
        reasons: Vec::new(),
    };
    let why = "The ledger timeout and retries changed, and the example environment sets `LEDGER_URL` now.";
    p.proposal = None;
    let offer = proposal(
        p,
        Offered::Edit(edits),
        &why.replace('`', ""),
        &[TIMEOUT.0, 1531],
        now - 5 * MIN,
    );
    p.propose(offer);
}

/// AutoWiki would archive `p`.
pub fn to_archive(p: &mut Page, now: u64) {
    let why =
        "The refund sweeper and its queue were removed, so nothing this runbook describes is left.";
    let offer = proposal(p, Offered::Archive, why, &[1533], now - 5 * MIN);
    p.propose(offer);
}

/// `p` as kk archived it.
pub fn archive(p: &mut Page, now: u64) {
    p.proposal = None;
    p.archived = Some(Archived {
        reason: "The refund sweeper and its queue were removed, so nothing this runbook describes is left.".into(),
        by: "kk".into(),
        at: now - 3 * DAY,
        before: None,
    });
}

pub fn offer(now: u64) -> NewPage {
    let text = Text {
        title: "Refund webhooks".into(),
        body: OFFERED.into(),
        summary: "Write Refund webhooks".into(),
    };
    let mut page = Page::new(
        OFFER,
        "Engineering",
        3,
        text,
        auto(now - DAY),
        Origin::AutoWiki(by(&[1518])),
    );
    page.baseline = Some(NOW_AT.into());
    page.sources = [
        ("1".to_owned(), code("src/webhooks/refunds.ts", 9, 44)),
        ("2".to_owned(), code("src/webhooks/sign.ts", 3, 21)),
    ]
    .into();
    NewPage {
        id: OFFER,
        page,
        reason:
            "Refund webhooks are a new feature that merchants rely on, and no page describes them."
                .into(),
        declined: None,
    }
}

const OFFERED: &str = r##"When a refund settles, payments-api tells the merchant with a signed webhook. Merchants use it to update their own orders.[^1]

## Events

| Event | Sent when |
|---|---|
| `refund.succeeded` | The ledger confirmed the refund.[^1] |
| `refund.failed` | The last attempt failed.[^1] |

## Checking a webhook

Every request carries a `Payments-Signature` header: an HMAC of the body with the merchant's webhook secret.[^2] See [[Idempotency keys]] for how repeats are told apart.
"##;

fn job(kind: JobKind, input: u64, output: u64, secs: u64) -> JobUse {
    JobUse {
        kind,
        usage: Some(Usage {
            input,
            cached: input * 4,
            output,
        }),
        secs,
        ok: true,
    }
}

fn looked(
    id: PageId,
    title: &str,
    listed: Why,
    check: Check,
    reason: &str,
    outcome: Outcome,
) -> PageUpdate {
    PageUpdate {
        id,
        title: title.into(),
        listed: vec![listed],
        check,
        reason: reason.into(),
        outcome,
    }
}

fn saved(revision: u32) -> Outcome {
    Outcome::Saved {
        revision,
        removed: Vec::new(),
    }
}

fn update(started: u64, prs: &[(u32, &str)], pages: Vec<PageUpdate>) -> UpdateRecord {
    let jobs = pages.iter().filter(|p| p.check == Check::Change);
    let jobs = jobs.map(|_| job(JobKind::Edit, 6_200, 1_300, 41));
    UpdateRecord {
        started,
        finished: Some(started + 3 * MIN),
        asked: false,
        rebuild: false,
        runner: runner(),
        branch: "main".into(),
        from: THEN_AT.into(),
        commit: NOW_AT.into(),
        prs: prs
            .iter()
            .map(|(n, title)| (*n, (*title).to_owned()))
            .collect(),
        direct: 0,
        jobs: [job(JobKind::Judge, 9_800, 1_150, 38)]
            .into_iter()
            .chain(jobs)
            .collect(),
        pages,
        created: Vec::new(),
        stopped: None,
        waits: None,
    }
}

const CONFIG: &str = "src/config/ledger.ts";

/// The worked example.
pub fn example(now: u64) -> UpdateRecord {
    let cites = || Why::LinesChanged(CONFIG.into());
    let pages = vec![
        looked(
            GETTING_STARTED,
            "Getting started",
            cites(),
            Check::Change,
            REASON,
            Outcome::Proposed {
                removed: Vec::new(),
            },
        ),
        looked(
            ARCHITECTURE,
            "Architecture",
            Why::FileChanged("src/ledger/client.ts".into()),
            Check::NoChange,
            "Describes the retry flow, which didn't change.",
            Outcome::Unchanged,
        ),
        looked(
            LEDGER,
            "Ledger integration",
            cites(),
            Check::Change,
            REASON,
            saved(2),
        ),
    ];
    update(now - 15 * MIN, &[TIMEOUT], pages)
}

fn past(now: u64) -> Vec<(u32, UpdateRecord)> {
    let removed = Removed {
        sentence: "Keys are kept for 24 hours because the dashboard retries for at most a day.[^3]"
            .into(),
        instead: "Keys are kept for 24 hours.[^3]".into(),
        why: RemovedWhy::ReasonNotStated,
    };
    let failed = "Claude Code gave no usable answer twice in a row";
    let mut mixed = update(
        now - DAY,
        &[
            (1518, "Send refund webhooks"),
            (1520, "Store request hashes with idempotency keys"),
        ],
        vec![
            looked(
                IDEMPOTENCY,
                "Idempotency keys",
                Why::LinesChanged("src/idempotency/store.ts".into()),
                Check::Change,
                "The table stores a hash of the request now.",
                Outcome::Saved {
                    revision: 1,
                    removed: vec![removed],
                },
            ),
            looked(
                RUNBOOK,
                "Runbook: Refund failures",
                Why::TermGone("refund_queue".into()),
                Check::Change,
                "The query names a table that was renamed.",
                Outcome::Failed { why: failed.into() },
            ),
        ],
    );
    mixed.created = vec![Created {
        id: OFFER,
        title: "Refund webhooks".into(),
        reason: "Refund webhooks are a new feature, and no page describes them.".into(),
        outcome: Outcome::Proposed {
            removed: Vec::new(),
        },
    }];
    let same = update(
        now - 3 * DAY,
        &[(1509, "Rename the retry helpers")],
        vec![looked(
            ARCHITECTURE,
            "Architecture",
            Why::FileChanged("src/ledger/client.ts".into()),
            Check::NoChange,
            "The helpers it names are the same; only private ones were renamed.",
            Outcome::Unchanged,
        )],
    );
    let mut asked = update(
        now - 6 * DAY,
        &[(1497, "Freeze releases on Fridays")],
        vec![looked(
            RELEASE,
            "Release process",
            Why::LinesChanged("docs/releasing.md".into()),
            Check::Change,
            "The Friday freeze is new.",
            saved(1),
        )],
    );
    asked.asked = true;
    vec![(4, example(now)), (3, mixed), (2, same), (1, asked)]
}

/// Merged, and not in the wiki yet.
pub fn merged(prs: &[(u32, &str)], now: u64) -> Merged {
    let pr = |(n, title): &(u32, &str)| MergedPr {
        trusted: true,
        number: *n,
        title: (*title).to_owned(),
        body: String::new(),
        author: "priya".into(),
        merged_at: now - 4 * MIN,
        commits: Vec::new(),
        discussion: Vec::new(),
        files: Vec::new(),
    };
    Merged {
        direct_files: Vec::new(),
        from: NOW_AT.into(),
        to: COMMIT.into(),
        prs: prs.iter().map(pr).collect(),
        direct: Vec::new(),
        cut: false,
    }
}

/// What waits, with the files it changed: the code behind Architecture, Ledger integration and the runbook.
pub fn waiting(now: u64) -> Merged {
    let mut merged = merged(&WAITING, now);
    for pr in &mut merged.prs {
        pr.files = [CONFIG, "src/ledger/client.ts", "src/refunds/sweeper.ts"]
            .map(Into::into)
            .into();
    }
    merged
}

/// Three commits pushed without a pull request, to the code behind Architecture.
pub fn pushed(now: u64) -> Merged {
    let mut merged = merged(&[], now);
    merged.direct_files = vec!["src/ledger/client.ts".into()];
    merged.direct = ["Log ledger timeouts", "Name the client", "Fix a typo"]
        .map(|said| DirectCommit {
            id: COMMIT.into(),
            message: said.into(),
        })
        .into();
    merged
}

pub const WAITING: [(u32, &str); 2] = [
    (1531, "Retry ledger calls that time out"),
    (1533, "Remove the refund sweeper"),
];

/// Everything is checked, and nothing waits.
pub fn updates(now: u64) -> Updates {
    Updates {
        past: past(now),
        processed: Some(Processed {
            branch: "main".into(),
            commit: NOW_AT.into(),
            paused: false,
            ..Processed::default()
        }),
        waiting: Some(merged(&[], now)),
        offers: vec![offer(now)],
        ..Updates::default()
    }
}

/// An update over the two merges that wait, in the middle of its pages.
pub fn running(now: u64) -> Running {
    let config = || Why::LinesChanged(CONFIG.into());
    let reason = "Timeouts are retried now, three times.";
    let mut record = update(
        now - 2 * MIN,
        &WAITING,
        vec![
            looked(
                GETTING_STARTED,
                "Getting started",
                config(),
                Check::Change,
                reason,
                Outcome::Waiting,
            ),
            looked(
                ARCHITECTURE,
                "Architecture",
                Why::FileChanged("src/ledger/client.ts".into()),
                Check::Change,
                "The nightly sweeper is gone.",
                saved(2),
            ),
            looked(
                LEDGER,
                "Ledger integration",
                config(),
                Check::Change,
                reason,
                Outcome::Waiting,
            ),
            looked(
                RUNBOOK,
                "Runbook: Refund failures",
                Why::TermGone("refund-sweeper".into()),
                Check::Archive,
                "Nothing it describes is left.",
                Outcome::Waiting,
            ),
        ],
    );
    record.finished = None;
    Running {
        record,
        stage: Stage::Editing,
        doing: vec![
            (GETTING_STARTED, "Read: src/config/ledger.ts".into()),
            (LEDGER, "Grep: retries".into()),
        ],
        stopping: false,
    }
}

/// An update that found more pages than it may change: every page there is, and more.
pub fn over_limit(now: u64) -> UpdateRecord {
    let changed = "The service was renamed from payments-api to payments.";
    let check = |i: u64| PageCheck {
        page: PageId(i),
        listed: vec![Why::LinesChanged("README.md".into())],
        check: Check::Change,
        reason: changed.into(),
        evidence: String::new(),
        anchors: Anchors::default(),
    };
    let names = pages(now);
    let row = |i: u64| {
        let title = names
            .get(i as usize - 1)
            .map_or_else(|| format!("Page {i}"), |p| p.title().to_owned());
        looked(
            PageId(i),
            &title,
            Why::LinesChanged("README.md".into()),
            Check::Change,
            changed,
            Outcome::Waiting,
        )
    };
    let mut record = update(
        now - 6 * MIN,
        &[(1540, "Rename the service to payments")],
        (1..=8).map(row).collect(),
    );
    record.finished = None;
    record.jobs.truncate(1);
    record.waits = Some(Judged {
        pages: (1..=12).map(check).collect(),
        create: Vec::new(),
        questions: Vec::new(),
    });
    record
}
