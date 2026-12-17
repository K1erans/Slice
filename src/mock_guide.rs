//! Mock guided review of Priya's PR #1482 "Move refunds onto the ledger
//! service": its patch, the guide an agent would write for it, last round's
//! comments, and the stack it sits in. See `guide.rs` for the model.

use crate::guide::*;
use crate::mock_context as ctx;
use crate::state::{FileDiff, FileDiffExt};

fn d(path: &str, body: &str) -> FileDiff {
    FileDiff::new(path, body)
}

fn r(file: &str, start: u32, end: u32) -> CodeRef {
    CodeRef { file: file.into(), start, end }
}

fn s(v: &str) -> String {
    v.into()
}

pub const SERVICE: &str = "src/refunds/service.ts";
pub const CLIENT: &str = "src/ledger/client.ts";
pub const MIGRATION: &str = "db/migrations/0042_drop_refunds_table.sql";
pub const BACKFILL: &str = "scripts/backfill-refunds.ts";
pub const EVENTS: &str = "src/events/types.ts";
pub const LOCKFILE: &str = "package-lock.json";
pub const TEST: &str = "test/refunds/service.test.ts";

/// The PR's patch, one `FileDiff` per file.
pub fn pr_1482_files() -> Vec<FileDiff> {
    vec![
        d(
            SERVICE,
            "@@ -1,8 +1,9 @@
 import { Money, toMinorUnits } from \"../money\";
-import { Db } from \"../db\";
+import { LedgerClient, RefundReceipt } from \"../ledger/client\";
+import { Events } from \"../events\";
 import { PaymentStore, assertRefundable } from \"../payments\";

 export class RefundService {
-  constructor(private payments: PaymentStore, private db: Db) {}
+  constructor(private payments: PaymentStore, private ledger: LedgerClient, private events: Events) {}

@@ -14,12 +15,10 @@ export class RefundService {
-  async refund(paymentId: string, amount: Money) {
+  async refund(paymentId: string, amount: Money): Promise<RefundReceipt> {
     const payment = await this.payments.get(paymentId);
     assertRefundable(payment, amount);
-    await this.db.refunds.insert({
-      paymentId,
-      amount: toMinorUnits(amount),
-      status: \"pending\",
-    });
+    const receipt = await this.ledger.refund(paymentId, amount);
+    await this.events.emit(\"refund.created\", receipt);
+    return receipt;
   }
 }
",
        )
        .around(ctx::PR_SERVICE),
        d(
            CLIENT,
            "@@ -22,6 +22,28 @@ export class LedgerClient {
     return this.post(\"/v1/charges\", { paymentId, amount: toMinorUnits(amount) });
   }

+  /**
+   * Books a refund against the original charge. The ledger dedupes on
+   * (paymentId, amount, idempotencyKey), so retries are safe.
+   */
+  async refund(paymentId: string, amount: Money): Promise<RefundReceipt> {
+    const idempotencyKey = `refund:${paymentId}:${toMinorUnits(amount)}`;
+    const res = await this.post(\"/v1/refunds\", {
+      paymentId,
+      amount: toMinorUnits(amount),
+      idempotencyKey,
+    }, { timeoutMs: this.config.refundTimeoutMs ?? this.config.timeoutMs });
+    return RefundReceipt.parse(res);
+  }
+
   private async post(path: string, body: unknown, opts: PostOptions = {}) {
     const res = await fetch(new URL(path, this.config.baseUrl), {
       method: \"POST\",
       headers: { \"content-type\": \"application/json\" },
       body: JSON.stringify(body),
-      signal: AbortSignal.timeout(this.config.timeoutMs),
+      signal: AbortSignal.timeout(opts.timeoutMs ?? this.config.timeoutMs),
     });
-    return res.json();
+    if (!res.ok) throw new LedgerError(res.status, await res.text());
+    return res.json() as any;
   }
 }
",
        )
        .around(ctx::PR_CLIENT),
        d(
            MIGRATION,
            "@@ -0,0 +1,9 @@
+-- Refunds now live in the ledger service (see scripts/backfill-refunds.ts).
+-- Run the backfill BEFORE this migration: it copies every row first.
+BEGIN;
+
+DROP INDEX IF EXISTS refunds_payment_id_idx;
+DROP TABLE refunds;
+
+COMMIT;
+-- No down migration: the data lives in the ledger now.
",
        ),
        d(
            BACKFILL,
            "@@ -0,0 +1,22 @@
+import { db } from \"../src/db\";
+import { ledger } from \"../src/ledger\";
+import { fromMinorUnits } from \"../src/money\";
+
+/** Copies every row of `refunds` into the ledger. Safe to run twice. */
+async function main() {
+  const rows = await db.refunds.all();
+  let copied = 0;
+  for (const row of rows) {
+    await ledger.refund(row.paymentId, fromMinorUnits(row.amount));
+    copied++;
+    if (copied % 500 === 0) console.log(`copied ${copied}/${rows.length}`);
+  }
+  console.log(`done: ${copied} refunds`);
+}
+
+main().catch((err) => {
+  console.error(err);
+  process.exit(1);
+});
+
+// TODO: rows with status \"failed\" are copied too. Should they be?
",
        ),
        d(
            EVENTS,
            "@@ -8,6 +8,7 @@ export type EventName =
   | \"payment.captured\"
   | \"payment.failed\"
+  | \"refund.created\"
   | \"payout.sent\";

 export interface EventMap {
@@ -18,4 +19,5 @@ export interface EventMap {
   \"payment.failed\": { paymentId: string; reason: string };
+  \"refund.created\": RefundReceipt;
   \"payout.sent\": { payoutId: string };
 }
",
        )
        .around(ctx::PR_EVENTS),
        d(
            LOCKFILE,
            "@@ -1,7 +1,7 @@
 {
   \"name\": \"payments-api\",
-  \"version\": \"2.31.0\",
+  \"version\": \"2.32.0\",
   \"lockfileVersion\": 3,
   \"requires\": true,
   \"packages\": {
",
        )
        .around(ctx::PR_LOCKFILE),
        d(
            TEST,
            "@@ -1,10 +1,24 @@
 import { describe, expect, it, vi } from \"vitest\";
 import { RefundService } from \"../../src/refunds/service\";

 describe(\"RefundService.refund\", () => {
-  it(\"inserts a pending refund\", async () => {
-    const db = fakeDb();
-    await new RefundService(payments(), db).refund(\"pay_1\", eur(10));
-    expect(db.refunds.rows).toHaveLength(1);
+  it(\"books the refund in the ledger and emits refund.created\", async () => {
+    const ledger = { refund: vi.fn().mockResolvedValue({ id: \"rf_1\" }) };
+    const events = { emit: vi.fn() };
+    const svc = new RefundService(payments(), ledger as any, events as any);
+    const receipt = await svc.refund(\"pay_1\", eur(10));
+    expect(ledger.refund).toHaveBeenCalledWith(\"pay_1\", eur(10));
+    expect(events.emit).toHaveBeenCalledWith(\"refund.created\", receipt);
+  });
+
+  it(\"does not emit when the ledger call fails\", async () => {
+    const ledger = { refund: vi.fn().mockRejectedValue(new Error(\"503\")) };
+    const events = { emit: vi.fn() };
+    const svc = new RefundService(payments(), ledger as any, events as any);
+    await expect(svc.refund(\"pay_1\", eur(10))).rejects.toThrow(\"503\");
+    expect(events.emit).not.toHaveBeenCalled();
   });
 });
",
        )
        .around(ctx::PR_TEST),
    ]
}

/// The guide the agent writes for #1482.
pub fn pr_1482_guide() -> Guide {
    Guide {
        title: s("Move refunds onto the ledger service"),
        intent: s("Refunds wrote straight to the payments DB. They now go through `LedgerClient`, so the ledger is the one source of truth, and the old `refunds` table is copied over and dropped."),
        overview: Some(s("The heart of it is one call: `RefundService.refund` stops inserting a row and asks the ledger to book the refund, then emits `refund.created`. Everything else follows from that: the client grows a `refund()` method with an idempotency key, a backfill copies the old rows, and a migration drops the table for good. That last step is the one you can't take back.")),
        sections: vec![
            Section {
                title: s("Refunds are booked in the ledger"),
                overview: s("`RefundService.refund` no longer writes to `db.refunds`. It calls `LedgerClient.refund()` and returns the ledger's receipt, then emits `refund.created` so downstream consumers (emails, the dashboard) hear about it.\n\n- The receipt replaces the `pending` row: there is no local status any more.\n- The idempotency key is built from the payment and the amount, so a retried request books once.\n- `post()` now throws `LedgerError` on a non-2xx response instead of returning the error body."),
                door: Some(Door {
                    kind: DoorKind::TwoWay,
                    reason: s("Plain code: reverting the PR puts the DB write back. No data is moved by this chapter."),
                    blast_radius: s("Medium"),
                    ramifications: s("If the ledger is down, refunds fail loudly instead of queueing as `pending`."),
                }),
                sketch: Some(Sketch {
                    format: SketchFormat::Tree,
                    label: s("Call tree"),
                    content: s("POST /v1/payments/:id/refunds\n└─ RefundService.refund(paymentId, amount)\n   ├─ payments.get + assertRefundable\n   ├─ LedgerClient.refund()          # new\n   │  └─ post(\"/v1/refunds\", { idempotencyKey })\n   └─ events.emit(\"refund.created\")   # new"),
                }),
                diffs: vec![
                    DiffRef { file: s(SERVICE), summary: s("Swaps the `db.refunds.insert` for `ledger.refund()` and emits `refund.created` with the receipt.") },
                    DiffRef { file: s(CLIENT), summary: s("Adds `refund()` with an idempotency key and a refund-specific timeout; `post()` now throws on non-2xx.") },
                ],
                deep_read: Some(DeepRead {
                    pseudocode: s("refund(paymentId, amount):\n  payment = payments.get(paymentId)\n  assertRefundable(payment, amount)\n  key = \"refund:\" + paymentId + \":\" + minor(amount)   # new\n  receipt = ledger.post(\"/v1/refunds\", {.., key})      # new\n  if response not ok: throw LedgerError                 # new\n  events.emit(\"refund.created\", receipt)               # new\n  return receipt"),
                    call_stack: Vec::new(),
                    checks: vec![QuizQuestion {
                        kind: QuizKind::Tradeoff,
                        question: s("Why is the idempotency key built from the payment and the amount rather than a random UUID per request?"),
                        options: vec![
                            s("A retry of the same refund produces the same key, so the ledger books it once"),
                            s("UUIDs are too long for the ledger's key column"),
                            s("It lets the ledger sort refunds by amount"),
                            s("Random keys would leak the payment ID"),
                        ],
                        answer: 0,
                        explanation: s("A fresh UUID per attempt makes every retry look new, so a timeout followed by a retry would refund twice. Deriving the key from the request makes retries collapse. The cost: two genuine refunds of the same amount on one payment also collapse."),
                        refs: vec![r(CLIENT, 30, 30)],
                    }],
                    evidence: None,
                    prompts: Vec::new(),
                }),
                role: None,
            },
            Section {
                title: s("The refunds table is copied, then dropped"),
                overview: s("`scripts/backfill-refunds.ts` replays every row of `refunds` through `ledger.refund()`, and migration `0042` drops the table and its index. There is no down migration.\n\n- The backfill must run before the migration; nothing enforces the order.\n- Rows with status `failed` are copied too (there is a TODO about it).\n- Re-running the backfill is safe only because of the idempotency key from the first chapter."),
                door: Some(Door {
                    kind: DoorKind::OneWay,
                    reason: s("`DROP TABLE refunds` deletes data. Once it runs, rolling the code back has nothing to read."),
                    blast_radius: s("Large"),
                    ramifications: s("If the backfill missed rows, those refunds exist nowhere: support can't see them and finance can't reconcile them."),
                }),
                sketch: Some(Sketch {
                    format: SketchFormat::Diff,
                    label: s("Data flow"),
                    content: s("  payments DB            ledger service\n- refunds (table)  ──►  + /v1/refunds\n  backfill-refunds.ts copies every row\n- DROP TABLE refunds   (0042, no down migration)"),
                }),
                diffs: vec![
                    DiffRef { file: s(BACKFILL), summary: s("New script: copies every `refunds` row into the ledger, logging every 500.") },
                    DiffRef { file: s(MIGRATION), summary: s("Drops `refunds` and its index. No down migration.") },
                ],
                deep_read: Some(DeepRead {
                    pseudocode: s("backfill():\n  rows = db.refunds.all()                # every status, incl. failed\n  for row in rows:\n    ledger.refund(row.paymentId, row.amount)  # idempotent\n  print done\n\nmigration 0042:\n  DROP INDEX refunds_payment_id_idx\n  DROP TABLE refunds                     # irreversible"),
                    call_stack: vec![
                        CallFrame { func: s("deploy: npm run migrate"), file: s("package.json"), line: 12, note: s("runs pending migrations in order") },
                        CallFrame { func: s("0042_drop_refunds_table"), file: s(MIGRATION), line: 6, note: s("drops the table, no down step") },
                        CallFrame { func: s("backfill-refunds main()"), file: s(BACKFILL), line: 7, note: s("run by hand, before the deploy") },
                        CallFrame { func: s("LedgerClient.refund"), file: s(CLIENT), line: 29, note: s("books each row, deduped by key") },
                    ],
                    checks: Vec::new(),
                    evidence: Some(ChangeEvidence {
                        before: s("A refund issued last month: a row in `refunds` with status `succeeded`; support reads it from the DB."),
                        after: s("The same refund: copied to the ledger by the backfill, then the row is gone; support reads it from the ledger."),
                        proof: s(""),
                    }),
                    prompts: vec![
                        WrittenPrompt {
                            question: s("What happens to a refund that was written after the backfill ran but before migration 0042?"),
                            answer: s("It is lost. Old code still writes to `refunds` until the deploy, the backfill has already finished, and 0042 drops the table with that row in it. Nothing in the diff closes the gap: the backfill would need to run again after the code switch, or the migration should refuse to run while uncopied rows exist."),
                            refs: vec![r(BACKFILL, 7, 13), r(MIGRATION, 1, 6)],
                        },
                        WrittenPrompt {
                            question: s("Why is it safe to run the backfill twice, and what would make it unsafe?"),
                            answer: s("Every call uses the key `refund:<paymentId>:<amount>`, so the ledger dedupes a second copy. It becomes unsafe for two genuine refunds of the same amount on one payment: they share a key and the second is dropped."),
                            refs: vec![r(CLIENT, 29, 31)],
                        },
                    ],
                }),
                role: None,
            },
            Section {
                title: s("refund.created joins the event types"),
                overview: s("Adds `refund.created` to `EventName` and `EventMap`, carrying the ledger's `RefundReceipt`. Pure typing glue for the first chapter's `emit`."),
                door: None,
                sketch: None,
                diffs: vec![DiffRef { file: s(EVENTS), summary: s("New event name and its payload type.") }],
                deep_read: None,
                role: Some(s("typing glue for chapter 01’s `emit`")),
            },
        ],
        unplaced: vec![s(LOCKFILE)],
        tests: vec![DiffRef { file: s(TEST), summary: s("Rewrites the service test for the ledger path and adds a failure case.") }],
        tests_overview: s("Before: one test asserted a `pending` row was inserted. After: the refund is booked in the ledger and `refund.created` is emitted with the receipt; when the ledger call fails, nothing is emitted. Nothing tests the backfill or the migration."),
        whiteboard: Some(Whiteboard {
            summary: s("Refunds stop being rows in our DB and become entries in the ledger service. `RefundService` asks the ledger to book each refund with a deterministic idempotency key and emits an event with the receipt. Existing rows are replayed into the ledger by a one-off script, then the table is dropped. The decision most worth defending is dropping the table in the same PR as the switch, with no window where both exist."),
            deviations: vec![Deviation {
                planned: s("Keep the refunds table read-only for a release, then drop it."),
                built: s("The table is dropped in this PR (migration 0042)."),
                refs: vec![r(MIGRATION, 6, 6)],
            }],
            decisions: vec![
                Decision {
                    area: s("Source of truth"),
                    choice: s("Ledger service owns refunds; no local copy"),
                    provenance: Provenance::Stated,
                    evidence: s("PR description: \"so the ledger is the source of truth\""),
                    alternative: s("Write to both, reconcile nightly"),
                    matters: s("Ledger downtime now blocks refunds outright."),
                    refs: vec![r(SERVICE, 18, 20)],
                },
                Decision {
                    area: s("Idempotency key"),
                    choice: s("`refund:<paymentId>:<minor amount>`"),
                    provenance: Provenance::Default,
                    evidence: s("Nothing in the PR says how retries should dedupe."),
                    alternative: s("A request UUID passed down from the API layer"),
                    matters: s("Two real refunds of the same amount on one payment collapse into one."),
                    refs: vec![r(CLIENT, 30, 30)],
                },
                Decision {
                    area: s("Table removal"),
                    choice: s("Drop `refunds` now, with no down migration"),
                    provenance: Provenance::Guess,
                    evidence: s("The migration comment says to run the backfill first, but nothing enforces it."),
                    alternative: s("Rename to `refunds_archive` and drop next release"),
                    matters: s("Any row written between the backfill and the deploy is gone for good."),
                    refs: vec![r(MIGRATION, 1, 6)],
                },
                Decision {
                    area: s("Error handling"),
                    choice: s("`post()` throws `LedgerError` on non-2xx"),
                    provenance: Provenance::Inferred,
                    evidence: s("Callers already expect `charge()` to throw on failure."),
                    alternative: s("Return a result type and let callers decide"),
                    matters: s("Every caller of `post()` now sees exceptions it didn't before."),
                    refs: vec![r(CLIENT, 47, 48)],
                },
            ],
            weakest_point: s("Nothing enforces that the backfill runs (and finishes) before migration 0042 drops the table. A refund written in between is lost."),
            hardest_question: (
                s("How would you recover a refund that existed only in the dropped table?"),
                s("You couldn't from the database: 0042 has no down step and the backfill is the only copy. You would need a DB snapshot from before the deploy. The diff doesn't mention one."),
            ),
            failures: vec![
                (s("Ledger returns 503 during a refund"), s("The API returns an error; no `pending` row exists to retry later.")),
                (s("Backfill crashes halfway"), s("Re-running is safe thanks to the key, but only if someone notices before deploying.")),
            ],
            not_verified: vec![
                s("That the ledger really dedupes on the idempotency key (its code isn't in this diff)."),
                s("That no other service reads the `refunds` table."),
            ],
            quiz: vec![
                QuizQuestion {
                    kind: QuizKind::Fails,
                    question: s("A refund is issued after the backfill finished but before migration 0042 runs. What happens to it?"),
                    options: vec![
                        s("It's lost when the table is dropped"),
                        s("The migration copies it to the ledger first"),
                        s("The ledger rejects it as a duplicate"),
                        s("It stays in the table because DROP is skipped when rows exist"),
                    ],
                    answer: 0,
                    explanation: s("The old code writes to `refunds` until the deploy, and 0042 drops the table unconditionally. Nothing copies the late row."),
                    refs: vec![r(MIGRATION, 6, 6), r(BACKFILL, 7, 7)],
                },
                QuizQuestion {
                    kind: QuizKind::Tradeoff,
                    question: s("Why does the backfill call `ledger.refund()` row by row instead of a bulk import endpoint?"),
                    options: vec![
                        s("It reuses the idempotent path, so a rerun after a crash can't double-book"),
                        s("Bulk endpoints are slower for small tables"),
                        s("The ledger has no authentication on bulk endpoints"),
                    ],
                    answer: 0,
                    explanation: s("Going through `refund()` means every row gets the same idempotency key a live refund would, so the script is safe to run twice. A bulk import would need its own dedupe."),
                    refs: vec![r(BACKFILL, 10, 10)],
                },
                QuizQuestion {
                    kind: QuizKind::Behaviour,
                    question: s("The ledger call fails with a 503. What does `RefundService.refund` do now?"),
                    options: vec![
                        s("Throws LedgerError and emits nothing"),
                        s("Inserts a pending row to retry later"),
                        s("Emits refund.created with an empty receipt"),
                    ],
                    answer: 0,
                    explanation: s("`post()` throws on non-2xx, so `emit` is never reached. The new test \"does not emit when the ledger call fails\" covers it."),
                    refs: vec![r(CLIENT, 47, 47), r(TEST, 15, 21)],
                },
                QuizQuestion {
                    kind: QuizKind::Attack,
                    question: s("A client retries a refund request 5 times after timeouts. How many refunds are booked?"),
                    options: vec![s("One"), s("Five"), s("Zero: the ledger blocks retries")],
                    answer: 0,
                    explanation: s("All five carry the same key, so the ledger books the first and dedupes the rest."),
                    refs: vec![r(CLIENT, 30, 30)],
                },
            ],
        }),
        plan: Some(PlanSource { source: s("Claude Code session, 2 h ago"), messages: 38 }),
    }
}

/// Comments from the last review you sent on #1482, found again in the new code.
pub fn pr_1482_carry_over() -> Vec<CarryEntry> {
    vec![
        CarryEntry {
            id: 9001,
            file: s(MIGRATION),
            line: 6,
            side: Side::Additions,
            end: 6,
            anchor: s("DROP TABLE refunds;"),
            text: s("Can we keep this table for one release as a safety net?"),
            severity: Severity::Blocking,
            status: CarryStatus::Same,
            decision: CarryDecision::Pending,
            place: CarryPlace::Line,
            never_sent: false,
        },
        CarryEntry {
            id: 9002,
            file: s(CLIENT),
            line: 47,
            side: Side::Additions,
            end: 47,
            anchor: s("if (!res.ok) throw new LedgerError(res.status, await res.text());"),
            text: s("Please don't return the raw error body to callers."),
            severity: Severity::ShouldFix,
            status: CarryStatus::Changed,
            decision: CarryDecision::Pending,
            place: CarryPlace::Line,
            never_sent: false,
        },
        CarryEntry {
            id: 9003,
            file: s(SERVICE),
            line: 19,
            side: Side::Additions,
            end: 19,
            anchor: s("const receipt = await this.ledger.refund(paymentId, amount);"),
            text: s("Nit: `receipt` could be `booked`."),
            severity: Severity::Nit,
            status: CarryStatus::Moved,
            decision: CarryDecision::Pending,
            place: CarryPlace::Line,
            never_sent: false,
        },
        CarryEntry {
            id: 9004,
            file: s("src/refunds/status.ts"),
            line: 12,
            side: Side::Additions,
            end: 12,
            anchor: s("export type RefundStatus = \"pending\" | \"succeeded\";"),
            text: s("Missing the `failed` state."),
            severity: Severity::ShouldFix,
            status: CarryStatus::Gone,
            decision: CarryDecision::Pending,
            place: CarryPlace::Line,
            never_sent: false,
        },
        CarryEntry {
            id: 9005,
            file: String::new(),
            line: 0,
            side: Side::Additions,
            end: 0,
            anchor: String::new(),
            text: s("Say in the PR what a refund does while the ledger is down."),
            severity: Severity::ShouldFix,
            status: CarryStatus::Same,
            decision: CarryDecision::Pending,
            place: CarryPlace::Chapter(s("Refunds are booked in the ledger")),
            never_sent: false,
        },
        CarryEntry {
            id: 9006,
            file: String::new(),
            line: 0,
            side: Side::Additions,
            end: 0,
            anchor: String::new(),
            text: s("Thanks for splitting the client change out of the sweeper PR."),
            severity: Severity::Nit,
            status: CarryStatus::Same,
            decision: CarryDecision::Pending,
            place: CarryPlace::General,
            never_sent: false,
        },
    ]
}

/// Comments you wrote on #1482 last time and never sent, whose lines have
/// changed since, so they couldn't go back on them: "Unsent comments from last time".
pub fn pr_1482_unsent() -> Vec<CarryEntry> {
    vec![
        CarryEntry {
            id: 9011,
            file: s(CLIENT),
            line: 35,
            side: Side::Additions,
            end: 35,
            anchor: s("}, { timeoutMs: 5_000 });"),
            text: s("5 s is long for a refund: the checkout page waits on it."),
            severity: Severity::ShouldFix,
            status: CarryStatus::Changed,
            decision: CarryDecision::Pending,
            place: CarryPlace::Line,
            never_sent: true,
        },
        CarryEntry {
            id: 9012,
            file: s("src/refunds/status.ts"),
            line: 4,
            side: Side::Additions,
            end: 4,
            anchor: s("export const REFUND_STATUSES = [\"pending\", \"succeeded\"];"),
            text: s("Nit: this list duplicates the type above."),
            severity: Severity::Nit,
            status: CarryStatus::Gone,
            decision: CarryDecision::Pending,
            place: CarryPlace::Line,
            never_sent: true,
        },
    ]
}

/// `main ← #1479 ← #1482 ← #1485`: #1482 sits in a stack.
pub fn pr_1482_stack() -> Vec<StackLayer> {
    vec![
        StackLayer { number: 1479, title: s("Nightly refund sweeper"), head: s("sam/refund-sweeper"), base: s("main"), one_way: false, reviewed: 2, chapters: 2, posted: true },
        StackLayer { number: 1482, title: s("Move refunds onto the ledger service"), head: s("priya/ledger-refunds"), base: s("sam/refund-sweeper"), one_way: true, reviewed: 0, chapters: 3, posted: false },
        StackLayer { number: 1485, title: s("Refund receipts in the dashboard"), head: s("priya/refund-receipts"), base: s("priya/ledger-refunds"), one_way: false, reviewed: 0, chapters: 2, posted: false },
    ]
}

/// The fake agent's progress lines while "Writing the guide".
pub const PROGRESS: &[&str] = &[
    "Reading the patch: 7 files, +214 −97",
    "Reading src/refunds/service.ts",
    "Reading src/ledger/client.ts",
    "Reading db/migrations/0042_drop_refunds_table.sql",
    "Reading the PR description",
    "Looking for the plan: latest Claude Code session on priya/ledger-refunds",
    "Grouping files into chapters",
    "Calling doors: 0042 drops a table → one-way",
    "Writing the whiteboard: 4 decisions",
    "Writing the quiz",
    "Moving test files into the Tests card",
    "Validating the guide",
];
