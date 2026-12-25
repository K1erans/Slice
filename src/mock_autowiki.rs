//! Mock AutoWiki for acme/payments-api: eight pages in four groups, each with two to four
//! revisions by the people History already shows (kk KK, sam SM, priya PR).
//!
//! Each page's current text is written out in full; its older revisions are that text
//! with later edits taken back out (`.replace`), so History's diffs show real edits.
//! Two links point at pages nobody has written yet ([[Local ledger sandbox]] and
//! [[Deploy checklist]]), so the AutoWiki shows its missing-page links.

pub mod updates;

use slice_core::harness::Harness;
use slice_core::job::Usage;
use slice_core::wiki::copy::CleanCopy;
use slice_core::wiki::files::Excerpt;
use slice_core::wiki::plan::{JobKind, JobUse, Planned, Runner};
use slice_core::wiki::setup::Note;
use slice_core::wiki::write::{Removed, RemovedWhy};
use slice_core::wiki::{Lines, Origin, Page, PageId, Revision, Signed, Source, Text, Written};
use std::collections::BTreeMap;

use crate::autowiki::first::{Proposed, Row};
use crate::autowiki::record::{PageRun, PageState, Record};

/// One revision: `(author, age, summary, title, body)`.
type Rev = (&'static str, &'static str, &'static str, &'static str, String);

fn initials(author: &str) -> &'static str {
    match author {
        "kk" => "KK",
        "sam" => "SM",
        "priya" => "PR",
        _ => "?",
    }
}

/// How long ago an age in the data below was, in seconds.
fn seconds(age: &str) -> u64 {
    const DAY: u64 = 24 * 60 * 60;
    if age == "yesterday" {
        return DAY;
    }
    let (n, unit) = age.split_once(' ').expect("a number and a unit");
    let n: u64 = n.parse().expect("a number");
    n * match unit.trim_end_matches(" ago").trim_end_matches('s') {
        "min" => 60,
        "hour" => 60 * 60,
        "day" => DAY,
        "week" => 7 * DAY,
        other => panic!("mock AutoWiki age in {other:?}"),
    }
}

/// The AutoWiki at `now` (Unix seconds), ids from 1. A revision written "2 days ago" is always two days old.
pub fn pages(now: u64) -> Vec<Page> {
    let page = |(i, (group, order, revs)): (usize, (&str, u32, Vec<Rev>))| Page {
        id: PageId(i as u64 + 1),
        group: group.into(),
        order,
        revisions: (1..)
            .zip(revs)
            .map(|(id, (author, age, summary, title, body))| Revision {
                id,
                title: title.into(),
                body,
                author: author.into(),
                author_initials: initials(author).into(),
                at: now - seconds(age),
                summary: summary.into(),
                origin: Origin::Person,
            })
            .collect(),
        handed_back: None,
        questions: Vec::new(),
        unanswered: Vec::new(),
        tried: Vec::new(),
        baseline: None,
        lines_at: None,
        sources: Default::default(),
        reasons: Vec::new(),
        gaps: Vec::new(),
        proposal: None,
        rejected: Vec::new(),
        archived: None,
    };
    raw().into_iter().enumerate().map(page).collect()
}

/// `s` with `from` replaced, checked: a mock edit that no longer matches its page is a bug.
fn edit(s: &str, from: &str, to: &str) -> String {
    assert!(s.contains(from), "mock AutoWiki edit no longer matches: {from:?}");
    s.replacen(from, to, 1)
}

fn raw() -> Vec<(&'static str, u32, Vec<Rev>)> {
    vec![
        ("Start here", 0, home()),
        ("Start here", 1, getting_started()),
        ("Engineering", 0, architecture()),
        ("Engineering", 1, ledger()),
        ("Engineering", 2, idempotency()),
        ("Process", 0, release()),
        ("Process", 1, contributing()),
        ("Operations", 0, runbook()),
    ]
}

// ---------------------------------------------------------------------------
// Start here

const HOME: &str = r##"Welcome to the **payments-api** AutoWiki. This is where the team keeps what doesn't fit in a README: how the service is put together, how we ship it, and what to do when it breaks at 3am.

## Start here

- New to the team? Read [[Getting started]] first, then [[Architecture]].
- Shipping a change? See [[Contributing]] and the [[Release process]].
- Paged about refunds? Go straight to [[Runbook: Refund failures]].

## Pages by area

| Area | Pages | Owner |
|---|---|---|
| Onboarding | [[Getting started]], [[Contributing]] | kk |
| Ledger | [[Ledger integration]], [[Idempotency keys]] | priya |
| Operations | [[Release process]], [[Runbook: Refund failures]] | sam |

> Keep pages short and link generously. If a page you need doesn't exist yet, link to it anyway: the link shows in amber and anyone can create the page from it.
"##;

fn home() -> Vec<Rev> {
    let v3 = HOME.to_owned();
    let v2 = edit(&v3, "- Paged about refunds? Go straight to [[Runbook: Refund failures]].\n", "");
    let v2 = edit(&v2, "| Operations | [[Release process]], [[Runbook: Refund failures]] | sam |\n", "| Operations | [[Release process]] | sam |\n");
    let v1 = edit(&v2, "\n## Pages by area\n\n| Area | Pages | Owner |\n|---|---|---|\n| Onboarding | [[Getting started]], [[Contributing]] | kk |\n| Ledger | [[Ledger integration]], [[Idempotency keys]] | priya |\n| Operations | [[Release process]] | sam |\n", "");
    let v1 = edit(&v1, "\n> Keep pages short and link generously. If a page you need doesn't exist yet, link to it anyway: the link shows in amber and anyone can create the page from it.\n", "");
    vec![
        ("sam", "3 weeks ago", "Create Home", "Home", v1),
        ("priya", "2 weeks ago", "Add pages by area and the linking tip", "Home", v2),
        ("kk", "2 days ago", "Link the refunds runbook", "Home", v3),
    ]
}

const GETTING_STARTED: &str = r##"This gets **payments-api** running on your machine in about ten minutes. You need Node 20, pnpm and Docker. To work fully offline, use the [[Local ledger sandbox]] instead of the ledger stub.

## Clone and install

1. Clone the repository and install dependencies.
2. Copy the example environment and set `LEDGER_URL`.
3. Start Postgres and the ledger stub with Docker Compose.

```sh
git clone git@github.com:acme/payments-api.git
cd payments-api
pnpm install
cp .env.example .env
docker compose up -d postgres ledger-stub
```

## Run the service

```sh
pnpm db:migrate
pnpm dev
```

The API listens on `localhost:4000`. Check it with `curl localhost:4000/healthz`: you should get `{"ok":true}`.

## Configuration

Settings come from the environment and are checked at startup with zod (see `src/config/ledger.ts`). The ones you'll touch most:

| Variable | Default | What it does |
|---|---|---|
| `LEDGER_URL` | none | Base URL of the ledger service |
| `LEDGER_TIMEOUT_MS` | `5000` | Timeout for each ledger call |
| `LEDGER_RETRIES` | `2` | Retries on 503 before giving up |

## Next steps

- Read [[Architecture]] for the big picture.
- Pick up a `good first issue` and follow [[Contributing]].
"##;

fn getting_started() -> Vec<Rev> {
    let v3 = GETTING_STARTED.to_owned();
    let v2 = edit(&v3, " To work fully offline, use the [[Local ledger sandbox]] instead of the ledger stub.", "");
    let v2 = edit(&v2, "| `LEDGER_TIMEOUT_MS` | `5000` | Timeout for each ledger call |\n", "");
    let v1 = edit(
        &v2,
        "## Configuration\n\nSettings come from the environment and are checked at startup with zod (see `src/config/ledger.ts`). The ones you'll touch most:\n\n| Variable | Default | What it does |\n|---|---|---|\n| `LEDGER_URL` | none | Base URL of the ledger service |\n| `LEDGER_RETRIES` | `2` | Retries on 503 before giving up |\n\n",
        "",
    );
    vec![
        ("sam", "3 weeks ago", "Create Getting started", "Getting started", v1),
        ("priya", "5 days ago", "Document the ledger environment variables", "Getting started", v2),
        ("kk", "25 min ago", "Add LEDGER_TIMEOUT_MS and the offline sandbox", "Getting started", v3),
    ]
}

// ---------------------------------------------------------------------------
// Engineering

const ARCHITECTURE: &str = r##"**payments-api** is a TypeScript service that takes payment intents from the web dashboard, books them in the ledger and talks to card processors. It holds no money itself: the [[Ledger integration|ledger]] is the source of truth.

## Request flow

1. The dashboard calls `POST /payment-intents` with an `Idempotency-Key` header.
2. We check the body and the key (see [[Idempotency keys]]) and create a pending intent.
3. `LedgerClient` books the intent; on success it becomes `confirmed`.
4. Webhooks from the processor settle or fail it later.

## Modules

| Module | Path | Responsibility |
|---|---|---|
| HTTP | `src/http/` | Routes, auth, request validation |
| Intents | `src/intents/` | Payment intent lifecycle |
| Ledger | `src/ledger/` | `LedgerClient`, retries, timeouts |
| Refunds | `src/refunds/` | Refund requests and the nightly sweeper |

### The ledger client

Every call to the ledger goes through one client, so timeouts and retries live in one place:

```ts
export class LedgerClient {
  constructor(private readonly config: LedgerConfig) {}

  async book(entry: LedgerEntry): Promise<BookingId> {
    // Retries on 503 with the same idempotency key.
    return this.post("/entries", entry, { timeoutMs: this.config.timeoutMs });
  }
}
```

> Never call the ledger with `fetch` directly. Skipping `LedgerClient` skips the retry policy and the idempotency header, and double-booked refunds are hard to unwind.

## Where to go next

- [[Ledger integration]] covers configuration and failure modes.
- [[Runbook: Refund failures]] is the on-call guide.
"##;

fn architecture() -> Vec<Rev> {
    let v2 = ARCHITECTURE.to_owned();
    let v1 = edit(&v2, "| Refunds | `src/refunds/` | Refund requests and the nightly sweeper |\n", "");
    let v1 = edit(&v1, "> Never call the ledger with `fetch` directly. Skipping `LedgerClient` skips the retry policy and the idempotency header, and double-booked refunds are hard to unwind.\n\n", "");
    let v1 = edit(&v1, "- [[Runbook: Refund failures]] is the on-call guide.\n", "");
    let v1 = edit(&v1, "    // Retries on 503 with the same idempotency key.\n", "");
    vec![
        ("sam", "3 weeks ago", "Create Architecture", "Architecture", v1),
        ("sam", "yesterday", "Add the refunds module and the LedgerClient rule", "Architecture", v2),
    ]
}

const LEDGER: &str = r##"How payments-api talks to the ledger service, and what to tune when it misbehaves.

## Configuration

`loadLedgerConfig` reads the environment once, at startup:

```ts
export const LedgerConfig = z.object({
  baseUrl: z.string().url(),
  timeoutMs: z.number().int().positive().default(5000),
  /** Per-request override for slow refund batches. */
  refundTimeoutMs: z.number().int().positive().optional(),
  retries: z.number().int().min(0).max(5).default(2),
});
```

`refundTimeoutMs` overrides the timeout for refund batches, which run slower. It is new in **v2.32.0**.

## Retries

- Retries only on `503` and network timeouts, never on a `4xx`.
- Backoff is 200 ms, then 800 ms.
- Every retry reuses the original `Idempotency-Key`, so a retried booking can't book twice.

## Failure modes

| Symptom | Likely cause | First step |
|---|---|---|
| `LedgerTimeoutError` spikes | Ledger under load | Check the ledger dashboard, then raise `LEDGER_TIMEOUT_MS` |
| `409 Conflict` on book | Reused idempotency key | See [[Idempotency keys]] |
| Refunds stuck in `pending` | Sweeper not running | Follow [[Runbook: Refund failures]] |
"##;

fn ledger() -> Vec<Rev> {
    let v3 = LEDGER.to_owned();
    let v2 = edit(
        &v3,
        "  timeoutMs: z.number().int().positive().default(5000),\n  /** Per-request override for slow refund batches. */\n  refundTimeoutMs: z.number().int().positive().optional(),\n",
        "  timeoutMs: z.number().default(5000),\n",
    );
    let v2 = edit(&v2, "`refundTimeoutMs` overrides the timeout for refund batches, which run slower. It is new in **v2.32.0**.\n\n", "");
    let v1 = edit(
        &v2,
        "## Retries\n\n- Retries only on `503` and network timeouts, never on a `4xx`.\n- Backoff is 200 ms, then 800 ms.\n- Every retry reuses the original `Idempotency-Key`, so a retried booking can't book twice.\n\n",
        "",
    );
    vec![
        ("priya", "2 weeks ago", "Create Ledger integration", "Ledger integration", v1),
        ("priya", "4 days ago", "Document the retry policy", "Ledger integration", v2),
        ("kk", "20 min ago", "Add refundTimeoutMs for refund batches", "Ledger integration", v3),
    ]
}

const IDEMPOTENCY: &str = r##"Clients send an `Idempotency-Key` header with every `POST`. The same key with the same body returns the first response; the same key with a different body is a `409 Conflict`.

## Storage

Keys live in Postgres for 24 hours:

```sql
CREATE TABLE idempotency_keys (
  key         text PRIMARY KEY,
  request_sha bytea NOT NULL,
  response    jsonb,
  created_at  timestamptz NOT NULL DEFAULT now()
);
```

A nightly job deletes rows older than a day.

## Rules

- Generate keys on the **client**, one per user action, not one per retry.
- Refund keys come from the refund id, so two refunds of the same amount never share a key.
- Never log a whole key; log its first 8 characters.

See [[Architecture]] for where the check happens in the request flow.
"##;

fn idempotency() -> Vec<Rev> {
    let v2 = IDEMPOTENCY.to_owned();
    let v1 = edit(&v2, "- Refund keys come from the refund id, so two refunds of the same amount never share a key.\n", "- Refund keys come from the payment id and the amount.\n");
    vec![
        ("sam", "5 hours ago", "Create Idempotency keys", "Idempotency keys", v1),
        ("priya", "1 hour ago", "Derive refund keys from the refund id", "Idempotency keys", v2),
    ]
}

// ---------------------------------------------------------------------------
// Process

const RELEASE: &str = r##"We ship from `main` with tags. A release is a tag; a deploy is that tag reaching production.

## Cutting a release

1. Make sure `main` is green and every PR in the release is merged.
2. Tag a release candidate from `main`, like `v2.32.0-rc.1`.
3. Push the tag. CI builds the image and deploys it to staging.
4. Smoke-test staging with the [[Deploy checklist]].
5. Tag the final version on the same commit and push it.

```sh
git checkout main && git pull
git tag -a v2.32.0-rc.1 -m "Release candidate: configurable ledger timeouts"
git push origin v2.32.0-rc.1
```

## Versioning

We follow semver:

- **Patch** (`v2.30.2`): bug fixes only.
- **Minor** (`v2.31.0`): new behaviour behind config or a flag.
- **Major**: breaking API changes. Talk to the dashboard team first.

## Rolling back

Re-deploy the previous tag from the deploy dashboard. Don't revert on `main` until the incident is over.

> Releases freeze on Fridays after 2pm. If it can't wait, ask in #payments-oncall.
"##;

fn release() -> Vec<Rev> {
    let v3 = RELEASE.to_owned();
    let v2 = edit(&v3, "\n> Releases freeze on Fridays after 2pm. If it can't wait, ask in #payments-oncall.\n", "");
    let v1 = edit(&v2, "\n## Rolling back\n\nRe-deploy the previous tag from the deploy dashboard. Don't revert on `main` until the incident is over.\n", "");
    let v1 = edit(&v1, "4. Smoke-test staging with the [[Deploy checklist]].\n5. Tag", "4. Tag");
    vec![
        ("sam", "3 weeks ago", "Create Release process", "Release process", v1),
        ("kk", "1 week ago", "Add rollback steps and the staging check", "Release process", v2),
        ("sam", "yesterday", "Note the Friday freeze", "Release process", v3),
    ]
}

const CONTRIBUTING: &str = r##"Thanks for helping out. A few habits keep `main` easy to read and easy to release.

## Branches

- Name branches `<you>/<short-topic>`, like `kk/ledger-timeout-config`.
- Keep a branch to one change. Stacked PRs are fine for big work.
- Rebase on `main` before asking for review.

## Commits

Write the summary in the imperative, under 60 characters:

```text
Read ledger timeout from config
```

Put the *why* in the description, not the *what*.

## Pull requests

1. Open the PR as a draft while CI runs.
2. Fill in the template: what changed, how you tested it, any rollout notes.
3. Request review from the owner listed on [[Home]].
4. Squash-merge once it is approved and green.

Reviewers: use **Guided review** in Slice for anything over 300 lines.

## Tests

Run `pnpm test` before pushing. Ledger tests use the stub from [[Getting started]] and never call a real ledger.
"##;

fn contributing() -> Vec<Rev> {
    let v2 = CONTRIBUTING.to_owned();
    let v1 = edit(&v2, "Reviewers: use **Guided review** in Slice for anything over 300 lines.\n\n", "");
    let v1 = edit(&v1, "- Keep a branch to one change. Stacked PRs are fine for big work.\n", "- Keep a branch to one change.\n");
    vec![
        ("kk", "2 weeks ago", "Create Contributing", "Contributing", v1),
        ("kk", "3 days ago", "Recommend Guided review for big PRs", "Contributing", v2),
    ]
}

// ---------------------------------------------------------------------------
// Operations

const RUNBOOK: &str = r##"You were paged because refunds are failing or stuck. Work through this in order and post updates in #payments-oncall.

## 1. Is the ledger healthy?

Check the ledger status page and our `LedgerTimeoutError` rate. If the ledger is down there is nothing to fix on our side: say so in the channel and wait.

## 2. Are refunds stuck in pending?

```sql
SELECT id, amount, created_at
FROM refunds
WHERE status = 'pending' AND created_at < now() - interval '1 hour'
ORDER BY created_at;
```

If rows come back, the nightly sweeper probably didn't run. Run it again:

```sh
pnpm job:refund-sweeper --since 24h
```

## 3. Escalate

- Still failing after 30 minutes: page the ledger team.
- Money moved twice: stop the sweeper and bring in finance before anything else.

> Don't retry refunds by hand with new idempotency keys. It's the fastest way to refund a customer twice. See [[Idempotency keys]].
"##;

fn runbook() -> Vec<Rev> {
    let v4 = RUNBOOK.to_owned();
    let v3 = edit(&v4, "- Money moved twice: stop the sweeper and bring in finance before anything else.\n", "- Money moved twice: tell finance.\n");
    let v2 = edit(&v3, "\n> Don't retry refunds by hand with new idempotency keys. It's the fastest way to refund a customer twice. See [[Idempotency keys]].\n", "");
    let v1 = edit(
        &v2,
        "```sql\nSELECT id, amount, created_at\nFROM refunds\nWHERE status = 'pending' AND created_at < now() - interval '1 hour'\nORDER BY created_at;\n```\n\nIf rows come back, the nightly sweeper probably didn't run. Run it again:",
        "Look for refunds pending for over an hour. If there are any, run the sweeper again:",
    );
    vec![
        ("sam", "1 week ago", "Create the refunds runbook", "Runbook: Refund failures", v1),
        ("priya", "yesterday", "Add the pending-refunds query", "Runbook: Refund failures", v2),
        ("sam", "6 hours ago", "Warn about manual retries", "Runbook: Refund failures", v3),
        ("kk", "1 hour ago", "Spell out the double-refund escalation", "Runbook: Refund failures", v4),
    ]
}

// ---------------------------------------------------------------------------
// A generated wiki, for scenes: the demo never shows one

/// The commit the generated pages describe.
pub const COMMIT: &str = "a1b2c3d4e5f60718293a4b5c6d7e8f9012345678";

fn runner() -> Runner {
    Runner {
        harness: Harness::Claude,
        model: None,
        effort: None,
    }
}

/// The outline of payments-api: every page the limit allows, and two the outline left out.
pub fn proposed() -> Proposed {
    let row = |group: &str, title: &str, questions: &[&str], left_out: Option<&str>| Row {
        on: left_out.is_none(),
        plan: Planned {
            default: None,
            title: title.into(),
            group: group.into(),
            questions: questions.iter().map(|q| (*q).to_owned()).collect(),
            start_from: Vec::new(),
        },
        left_out: left_out.map(str::to_owned),
    };
    let feature = "What does it do, how does it work and how can it fail?";
    let rows = vec![
        row("Start here", "Overview", &["What does this project do?", "Who is it for?"], None),
        row("Start here", "Getting started", &["How do I install, configure and run it?"], None),
        row(
            "Engineering",
            "Architecture",
            &["How is it structured?", "How do the parts interact?", "How does data move through it?"],
            None,
        ),
        row("Engineering", "Project map", &["Where does everything live?"], None),
        row("Engineering", "Refunds", &[feature], None),
        row("Engineering", "Idempotency keys", &[feature], None),
        row("Engineering", "Ledger postings", &[feature], None),
        row("Engineering", "Webhooks", &[feature], None),
        row("Engineering", "Configuration", &["What settings and environment variables are there?"], None),
        row(
            "Engineering",
            "Dependencies",
            &["Which outside services and key libraries does it rely on, and what for?"],
            None,
        ),
        row("Engineering", "Decisions", &["What significant choices were made, and why?"], None),
        row("Process", "Testing", &["How do I run the tests and check a change?"], None),
        row("Process", "Contributing", &["What conventions should I follow?"], None),
        row(
            "Process",
            "Release and deployment",
            &["How is it built, released and deployed?"],
            Some("The repository has no build or deploy files."),
        ),
        row(
            "Operations",
            "Troubleshooting",
            &["What known problems exist, and how are they fixed?"],
            Some("No document or commit describes one."),
        ),
    ];
    Proposed {
        copy: CleanCopy {
            repo: "/home/kk/Code/payments-api".into(),
            root: "/home/kk/.cache/slice/wiki/payments-api".into(),
            branch: "main".into(),
            commit: COMMIT.into(),
        },
        runner: runner(),
        place: crate::views::review::job::HERE.into(),
        project_kind: "TypeScript web service".into(),
        rows,
        jobs: Vec::new(),
        minutes: Some((12, 20)),
    }
}

/// The run that writes [`proposed`]'s pages, `done` of them written. The ids are [`written`]'s.
pub fn record(now: u64, done: usize) -> Record {
    let removed = |sentence: &str, instead: &str, why| Removed {
        sentence: sentence.into(),
        instead: instead.into(),
        why,
    };
    let pages: Vec<PageRun> = proposed()
        .rows
        .into_iter()
        .filter(|r| r.on)
        .enumerate()
        .map(|(i, r)| PageRun {
            id: PageId(101 + i as u64),
            order: i as u32,
            state: if i >= done {
                PageState::Waiting
            } else {
                PageState::Done {
                    removed: match i {
                        1 => vec![removed(
                            "The sandbox key is shared by the whole team, so ask before you rotate it.[^4]",
                            "",
                            RemovedWhy::QuoteNotFound,
                        )],
                        4 => vec![
                            removed(
                                "The worker retries five times because the ledger is usually back within a minute.[^2]",
                                "The worker retries five times.[^2]",
                                RemovedWhy::ReasonNotStated,
                            ),
                            removed(
                                "Refunds over €10,000 wait for a second approval in the `finance` queue.[^7]",
                                "",
                                RemovedWhy::SourceGone,
                            ),
                        ],
                        _ => Vec::new(),
                    },
                }
            },
            plan: r.plan,
        })
        .collect();
    let job = |kind, input, cached, output, secs| JobUse {
        kind,
        usage: Some(Usage { input, cached, output }),
        secs,
        ok: true,
    };
    let mut jobs = vec![job(JobKind::Outline, 41_200, 310_000, 3_900, 96)];
    for i in 0..done as u64 {
        jobs.push(job(JobKind::Page, 38_000 + 900 * i, 420_000 + 7_000 * i, 5_200 + 130 * i, 118 + 4 * i));
        jobs.push(job(JobKind::ReasonCheck, 9_400 + 200 * i, 22_000, 1_100, 31));
    }
    let all = pages.len();
    Record {
        started: now - 21 * 60,
        finished: (done == all).then(|| now - 4 * 60),
        runner: runner(),
        branch: "main".into(),
        commit: COMMIT.into(),
        pages,
        jobs,
        stopped: None,
    }
}

/// The first `n` pages [`record`] wrote.
pub fn written(now: u64, n: usize) -> Vec<Page> {
    let run = record(now, n);
    let origin = || {
        Origin::AutoWiki(Written {
            prs: Vec::new(),
            commit: COMMIT.into(),
            tool: Harness::Claude,
            model: None,
        })
    };
    let page = |p: PageRun| {
        let refunds = p.plan.title == "Refunds";
        let body = if refunds { REFUNDS.to_owned() } else { format!("{}\n", p.plan.questions.join(" ")) };
        let text = Text {
            title: p.plan.title.clone(),
            body,
            summary: format!("Write {}", p.plan.title),
        };
        let by = Signed {
            name: "AutoWiki".into(),
            initials: "AW".into(),
            at: now - 6 * 60,
        };
        let mut page = Page::new(p.id, &p.plan.group, p.order, text, by, origin());
        page.baseline = Some(COMMIT.into());
        if refunds {
            page.sources = refund_sources();
            page.gaps = vec!["How long does a customer wait for a refund?".into()];
        }
        page
    };
    run.pages.into_iter().take(n).map(page).collect()
}

const REFUNDS: &str = r##"A refund returns all or part of a captured payment. The API records it, and a worker moves the money through the [[Ledger postings|ledger]].[^1]

## How a refund runs

1. `POST /refunds` checks the amount against what is left of the payment and stores the refund as `pending`.[^1]
2. The worker picks it up and posts it to the ledger with the refund's id as the [[Idempotency keys|idempotency key]], so a retry can't pay twice.[^2][^3]
3. When the ledger confirms, the refund turns `succeeded` and a webhook goes out.[^2]

## What can go wrong

| Failure | What happens |
|---|---|
| The ledger times out | The worker retries five times, then marks the refund `failed`.[^2] |
| The amount is too high | The request is refused with `422`.[^1] |
| A refund stays `pending` | The runbook says how to release it by hand.[^5] |

Partial refunds came later, once merchants asked for them.[^4] Finance closes the books on the first working day, so refunds made that morning land in the old month.[^6]

Support can see a refund's state in the dashboard.
"##;

fn refund_sources() -> BTreeMap<String, Source> {
    let lines = |path: &str, start, end| Lines {
        path: path.into(),
        start,
        end,
        hash: String::new(),
        commit: COMMIT.into(),
    };
    [
        ("1", Source::Code(lines("src/refunds/create.ts", 14, 41))),
        ("2", Source::Code(lines("src/refunds/worker.ts", 22, 30))),
        ("3", Source::Commit { id: "4be07d5519c2aa".into() }),
        ("4", Source::PullRequest { number: 1391 }),
        ("5", Source::Document(lines("docs/runbooks/refund-failures.md", 8, 19))),
        (
            "6",
            Source::Note(Note {
                text: "Finance closes the books on the first working day of the month.".into(),
                by: "kk".into(),
                on: "2026-12-23".into(),
            }),
        ),
    ]
    .into_iter()
    .map(|(id, source)| (id.to_owned(), source))
    .collect()
}

/// The lines behind source 2 of [`written`]'s Refunds.
pub fn excerpt() -> Excerpt {
    Excerpt {
        first: 19,
        lines: r##"const MAX_ATTEMPTS = 5;

/** Posts one pending refund to the ledger. */
export async function settle(refund: Refund, ledger: Ledger) {
  for (let attempt = 1; attempt <= MAX_ATTEMPTS; attempt++) {
    const reply = await ledger.post(refund, { idempotencyKey: refund.id });
    if (reply.ok) return mark(refund, "succeeded");
    await sleep(backoff(attempt));
  }
  // Someone has to look at it: see the refund failures runbook.
  return mark(refund, "failed");
}

export function backoff(attempt: number): number {"##
            .lines()
            .map(str::to_owned)
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_revision_changes_its_page() {
        const NOW: u64 = 1_800_000_000;
        let pages = super::pages(NOW);
        assert!((6..=8).contains(&pages.len()));
        for (p, (_, _, raw)) in pages.iter().zip(super::raw()) {
            assert_eq!(p.check(), Ok(()));
            assert!((2..=4).contains(&p.revisions.len()), "{} has 2–4 revisions", p.title());
            for w in p.revisions.windows(2) {
                assert_ne!(w[0].body, w[1].body, "{}: revision {} changes something", p.title(), w[1].id);
            }
            for (r, (_, age, ..)) in p.revisions.iter().zip(raw) {
                assert_eq!(slice_core::wiki::age(r.at, NOW), age, "ages read as written");
            }
            assert!(slice_core::wiki::GROUPS.contains(&p.group.as_str()));
        }
    }
}
