//! Mock data so the UI is fully interactive before real git support exists.
//! Mirrors the scenario in the design: repo acme/payments-api, you are `kk` on
//! branch `kk/ledger-timeout-config` with 4 uncommitted changes and 1 unpushed
//! commit; Priya's PR #1482 is waiting on your review.

use crate::mock_context as ctx;
use crate::state::*;

pub fn account() -> Account {
    Account { login: "kk".into(), initials: "KK".into(), host: "github.com".into() }
}

pub fn repos() -> Vec<Repo> {
    vec![
        Repo { owner: "acme".into(), name: "payments-api".into(), host: "github.com".into() },
        Repo { owner: "acme".into(), name: "web-dashboard".into(), host: "github.com".into() },
        Repo { owner: "acme".into(), name: "ledger-service".into(), host: "github.com".into() },
        Repo { owner: "slice-team".into(), name: "slice".into(), host: "github.com".into() },
    ]
}

pub fn branches() -> Vec<Branch> {
    vec![
        Branch {
            name: "kk/ledger-timeout-config".into(),
            ahead: 1,
            behind: 0,
            published: true,
            last_commit_summary: "Read ledger timeout from config".into(),
            last_commit_age: "25 min ago".into(),
            author: "kk".into(),
            pull_request: None,
        },
        Branch {
            name: "main".into(),
            ahead: 0,
            behind: 0,
            published: true,
            last_commit_summary: "Merge pull request #1477 from acme/sam/idempotency-keys".into(),
            last_commit_age: "3 hours ago".into(),
            author: "sam".into(),
            pull_request: None,
        },
        Branch {
            name: "priya/ledger-refunds".into(),
            ahead: 0,
            behind: 2,
            published: true,
            last_commit_summary: "Route refunds through LedgerClient".into(),
            last_commit_age: "1 hour ago".into(),
            author: "priya".into(),
            pull_request: Some(1482),
        },
        Branch {
            name: "sam/refund-sweeper".into(),
            ahead: 0,
            behind: 0,
            published: true,
            last_commit_summary: "Add nightly refund sweeper job".into(),
            last_commit_age: "yesterday".into(),
            author: "sam".into(),
            pull_request: Some(1479),
        },
        Branch {
            name: "renovate/zod-3.x".into(),
            ahead: 0,
            behind: 0,
            published: true,
            last_commit_summary: "chore(deps): update dependency zod to v3.24.1".into(),
            last_commit_age: "2 days ago".into(),
            author: "renovate[bot]".into(),
            pull_request: Some(1471),
        },
    ]
}

fn d(path: &str, body: &str) -> FileDiff {
    FileDiff::new(path, body)
}

pub fn changes() -> Vec<ChangedFile> {
    vec![
        ChangedFile {
            path: "src/config/ledger.ts".into(),
            status: FileStatus::Modified,
            included: true,
            diff: d(
                "src/config/ledger.ts",
                r#"@@ -1,14 +1,19 @@
 import { z } from "zod";

 export const LedgerConfig = z.object({
   baseUrl: z.string().url(),
-  timeoutMs: z.number().default(5000),
+  timeoutMs: z.number().int().positive().default(5000),
+  /** Per-request override for slow refund batches. */
+  refundTimeoutMs: z.number().int().positive().optional(),
   retries: z.number().int().min(0).max(5).default(2),
 });

 export type LedgerConfig = z.infer<typeof LedgerConfig>;

 export function loadLedgerConfig(env: NodeJS.ProcessEnv): LedgerConfig {
   return LedgerConfig.parse({
     baseUrl: env.LEDGER_URL,
-    timeoutMs: 5000,
+    timeoutMs: env.LEDGER_TIMEOUT_MS && Number(env.LEDGER_TIMEOUT_MS),
+    refundTimeoutMs:
+      env.LEDGER_REFUND_TIMEOUT_MS && Number(env.LEDGER_REFUND_TIMEOUT_MS),
     retries: env.LEDGER_RETRIES && Number(env.LEDGER_RETRIES),
   });
 }
"#,
            )
            .around(ctx::CHANGES_CONFIG),
        },
        ChangedFile {
            path: "src/ledger/client.ts".into(),
            status: FileStatus::Modified,
            included: true,
            diff: d(
                "src/ledger/client.ts",
                r#"@@ -22,11 +22,13 @@ export class LedgerClient {
   constructor(private readonly config: LedgerConfig) {}

   async post<T>(path: string, body: unknown, opts: RequestOpts = {}): Promise<T> {
+    const timeout = opts.timeoutMs ?? this.config.timeoutMs;
     const res = await fetch(new URL(path, this.config.baseUrl), {
       method: "POST",
       headers: { "content-type": "application/json" },
       body: JSON.stringify(body),
-      signal: AbortSignal.timeout(5000),
+      signal: AbortSignal.timeout(timeout),
     });
     if (!res.ok) throw new LedgerError(res.status, await res.text());
     return res.json() as Promise<T>;
@@ -48,4 +49,6 @@ export class LedgerClient {
   async refund(id: string, amount: Money): Promise<RefundReceipt> {
-    return this.post(`/refunds/${id}`, { amount });
+    return this.post(`/refunds/${id}`, { amount }, {
+      timeoutMs: this.config.refundTimeoutMs,
+    });
   }
 }
"#,
            )
            .around(ctx::CHANGES_CLIENT),
        },
        ChangedFile {
            path: "test/ledger/client.test.ts".into(),
            status: FileStatus::Added,
            included: true,
            diff: d(
                "test/ledger/client.test.ts",
                r#"@@ -0,0 +1,18 @@
+import { describe, expect, it, vi } from "vitest";
+import { LedgerClient } from "../../src/ledger/client";
+
+describe("LedgerClient timeouts", () => {
+  it("uses the configured default timeout", async () => {
+    const spy = vi.spyOn(AbortSignal, "timeout");
+    const client = new LedgerClient({ baseUrl: "http://ledger", timeoutMs: 1234, retries: 0 });
+    await client.post("/ping", {}).catch(() => {});
+    expect(spy).toHaveBeenCalledWith(1234);
+  });
+
+  it("lets refunds override the timeout", async () => {
+    const spy = vi.spyOn(AbortSignal, "timeout");
+    const client = new LedgerClient({ baseUrl: "http://ledger", timeoutMs: 1000, refundTimeoutMs: 9000, retries: 0 });
+    await client.refund("r_1", { amount: 100, currency: "EUR" }).catch(() => {});
+    expect(spy).toHaveBeenCalledWith(9000);
+  });
+});
"#,
            ),
        },
        ChangedFile {
            path: ".env.example".into(),
            status: FileStatus::Modified,
            included: false,
            diff: d(
                ".env.example",
                r#"@@ -3,4 +3,6 @@ DATABASE_URL=postgres://localhost/payments
 LEDGER_URL=http://localhost:4010
 LEDGER_RETRIES=2
+LEDGER_TIMEOUT_MS=5000
+LEDGER_REFUND_TIMEOUT_MS=15000
 STRIPE_SECRET_KEY=sk_test_replace_me
"#,
            )
            .around(ctx::CHANGES_ENV),
        },
    ]
}

fn commit(
    sha: &str,
    summary: &str,
    description: &str,
    author: &str,
    initials: &str,
    age: &str,
    unpushed: bool,
    files: Vec<FileDiff>,
) -> Commit {
    Commit {
        stats: None,
        sha: sha.to_string().into(),
        summary: summary.to_string().into(),
        description: description.to_string().into(),
        author: author.to_string().into(),
        author_initials: initials.to_string().into(),
        age: age.to_string().into(),
        unpushed,
        tags: Vec::new(),
        files,
    }
}

pub fn commits() -> Vec<Commit> {
    let mut v = vec![
        commit(
            "9f3c1e2a7b6d4c0e8f1a2b3c4d5e6f708192a3b4",
            "Read ledger timeout from config",
            "Moves the hard-coded 5s timeout into LedgerConfig so ops can tune it per environment.",
            "kk",
            "KK",
            "25 min ago",
            true,
            vec![d(
                "src/config/ledger.ts",
                "@@ -3,6 +3,7 @@ export const LedgerConfig = z.object({\n   baseUrl: z.string().url(),\n+  timeoutMs: z.number().default(5000),\n   retries: z.number().int().min(0).max(5).default(2),\n });\n",
            )],
        ),
        commit(
            "4b1d9a0c2e3f45a6b7c8d9e0f1a2b3c4d5e6f7a8",
            "Merge pull request #1477 from acme/sam/idempotency-keys",
            "Add idempotency keys to payment intents",
            "sam",
            "SM",
            "3 hours ago",
            false,
            vec![d(
                "src/payments/intents.ts",
                "@@ -40,6 +40,8 @@ export async function createIntent(req: CreateIntent) {\n   const amount = toMinorUnits(req.amount);\n+  const key = req.idempotencyKey ?? crypto.randomUUID();\n+  await idempotency.claim(key);\n   return stripe.paymentIntents.create({ amount, currency: req.currency });\n }\n",
            )],
        ),
        commit(
            "c7e2f9a1b3d5c7e9f1a3b5c7d9e1f3a5b7c9d1e3",
            "Add idempotency keys to payment intents",
            "",
            "sam",
            "SM",
            "4 hours ago",
            false,
            vec![d(
                "src/payments/idempotency.ts",
                "@@ -0,0 +1,9 @@\n+import { redis } from \"../redis\";\n+\n+export const idempotency = {\n+  async claim(key: string) {\n+    const ok = await redis.set(`idem:${key}`, \"1\", { NX: true, EX: 86400 });\n+    if (!ok) throw new Error(\"duplicate request\");\n+  },\n+};\n+\n",
            )],
        ),
        commit(
            "1a2b3c4d5e6f7a8b9c0d1e2f3a4b5c6d7e8f9a0b",
            "Bump vitest to 2.1.8",
            "",
            "renovate[bot]",
            "R",
            "yesterday",
            false,
            vec![d(
                "package.json",
                "@@ -30,7 +30,7 @@\n     \"typescript\": \"^5.6.3\",\n-    \"vitest\": \"^2.1.4\"\n+    \"vitest\": \"^2.1.8\"\n   }\n }\n",
            )],
        ),
        commit(
            "5e6f7a8b9c0d1e2f3a4b5c6d7e8f9a0b1c2d3e4f",
            "Log ledger latency per endpoint",
            "Adds a histogram so we can see which ledger calls are slow before raising timeouts.",
            "priya",
            "PR",
            "yesterday",
            false,
            vec![d(
                "src/ledger/metrics.ts",
                "@@ -1,3 +1,9 @@\n import { metrics } from \"../observability\";\n+\n+export const ledgerLatency = metrics.histogram({\n+  name: \"ledger_request_duration_ms\",\n+  help: \"Ledger request latency\",\n+  labelNames: [\"endpoint\", \"status\"],\n+});\n",
            )],
        ),
        commit(
            "aa11bb22cc33dd44ee55ff6600112233445566778",
            "Fix rounding in currency conversion",
            "JPY has no minor units; we were multiplying by 100.",
            "kk",
            "KK",
            "2 days ago",
            false,
            vec![d(
                "src/money/convert.ts",
                "@@ -8,5 +8,6 @@ export function toMinorUnits(m: Money): number {\n-  return Math.round(m.amount * 100);\n+  const exp = MINOR_UNIT_EXPONENT[m.currency] ?? 2;\n+  return Math.round(m.amount * 10 ** exp);\n }\n",
            )
            .around(ctx::COMMIT_CONVERT)],
        ),
    ];
    let more = [
        ("Document refund states", "priya", "PR", "3 days ago"),
        ("Retry ledger calls on 503", "sam", "SM", "3 days ago"),
        ("Extract LedgerClient from refunds service", "priya", "PR", "4 days ago"),
        ("Add /healthz endpoint", "kk", "KK", "5 days ago"),
        ("Upgrade to Node 22", "sam", "SM", "1 week ago"),
        ("Initial refunds service", "priya", "PR", "2 weeks ago"),
    ];
    for (i, (s, a, ini, age)) in more.iter().enumerate() {
        v.push(commit(
            &fake_sha(i as u64 + 1),
            s,
            "",
            a,
            ini,
            age,
            false,
            vec![d("README.md", "@@ -1,3 +1,4 @@\n # payments-api\n+\n Handles payment intents and refunds.\n")],
        ));
    }
    v
}

pub fn pull_requests() -> Vec<PullRequest> {
    vec![
        PullRequest {
            number: 1482,
            title: "Move refunds onto the ledger service".into(),
            body: "Refunds currently write straight to the payments DB. This routes them through LedgerClient so the ledger is the source of truth.\n\n- Adds `LedgerClient.refund()`\n- Removes the direct `refunds` table writes\n- Backfill script in `scripts/backfill-refunds.ts`".into(),
            author: "priya".into(),
            author_initials: "PR".into(),
            head: "priya/ledger-refunds".into(),
            base: "main".into(),
            state: PrState::Open,
            checks: ChecksState::Passing,
            age: "1 hour ago".into(),
            additions: 214,
            deletions: 97,
            review_requested: true,
            head_sha: String::new(),
            labels: vec![],
            mine: false,
            unread: true,
            comments: vec![PrComment {
                author: "sam".into(),
                author_initials: "SM".into(),
                age: "40 min ago".into(),
                at: String::new(),
                verdict: None,
                body: "Do we need a feature flag for the backfill, or is it idempotent?".into(),
                location: None,
                bot: false,
            }],
            files: crate::mock_guide::pr_1482_files(),
            fork: false,
            head_ref: String::new(),
            check_runs: Vec::new(),
            readiness: None,
            threads: Vec::new(),
        },
        PullRequest {
            number: 1479,
            title: "Nightly refund sweeper".into(),
            body: "Retries refunds stuck in `pending` for more than an hour.".into(),
            author: "sam".into(),
            author_initials: "SM".into(),
            head: "sam/refund-sweeper".into(),
            base: "main".into(),
            state: PrState::Open,
            checks: ChecksState::Failing,
            age: "yesterday".into(),
            additions: 88,
            deletions: 3,
            review_requested: true,
            head_sha: String::new(),
            labels: vec![],
            mine: false,
            unread: false,
            comments: Vec::new(),
            files: vec![d(
                "src/jobs/refund-sweeper.ts",
                "@@ -0,0 +1,6 @@\n+export async function sweepRefunds() {\n+  const stuck = await db.refunds.where(\"status\", \"pending\").olderThan(\"1h\");\n+  for (const r of stuck) {\n+    await ledger.refund(r.paymentId, r.amount);\n+  }\n+}\n",
            )],
            fork: false,
            head_ref: String::new(),
            check_runs: Vec::new(),
            readiness: None,
            threads: Vec::new(),
        },
        PullRequest {
            number: 1475,
            title: "Make ledger timeouts configurable".into(),
            body: "Draft: first half of the timeout work. Superseded by kk/ledger-timeout-config once that lands.".into(),
            author: "kk".into(),
            author_initials: "KK".into(),
            head: "kk/ledger-timeouts-v1".into(),
            base: "main".into(),
            state: PrState::Draft,
            checks: ChecksState::Pending,
            age: "3 days ago".into(),
            additions: 12,
            deletions: 4,
            review_requested: false,
            head_sha: String::new(),
            labels: vec![],
            mine: true,
            unread: false,
            comments: vec![PrComment {
                author: "priya".into(),
                author_initials: "PR".into(),
                age: "2 days ago".into(),
                at: String::new(),
                verdict: None,
                body: "Should refunds get their own timeout? Batches can take 10s+.".into(),
                location: Some(("src/ledger/client.ts".into(), 29)),
                bot: false,
            }],
            files: vec![d(
                "src/ledger/client.ts",
                "@@ -27,5 +27,5 @@\n-      signal: AbortSignal.timeout(5000),\n+      signal: AbortSignal.timeout(this.config.timeoutMs),\n",
            )],
            fork: false,
            head_ref: String::new(),
            check_runs: Vec::new(),
            readiness: None,
            threads: Vec::new(),
        },
        PullRequest {
            number: 1471,
            title: "chore(deps): update dependency zod to v3.24.1".into(),
            body: "This PR contains the following updates: zod 3.23.8 → 3.24.1".into(),
            author: "renovate[bot]".into(),
            author_initials: "R".into(),
            head: "renovate/zod-3.x".into(),
            base: "main".into(),
            state: PrState::Open,
            checks: ChecksState::Passing,
            age: "2 days ago".into(),
            additions: 1,
            deletions: 1,
            review_requested: false,
            head_sha: String::new(),
            labels: vec![],
            mine: false,
            unread: false,
            comments: Vec::new(),
            files: vec![d(
                "package.json",
                "@@ -24,7 +24,7 @@\n-    \"zod\": \"^3.23.8\",\n+    \"zod\": \"^3.24.1\",\n",
            )],
            fork: false,
            head_ref: String::new(),
            check_runs: Vec::new(),
            readiness: None,
            threads: Vec::new(),
        },
    ]
}

/// A deterministic, random-looking 40-hex-digit SHA for mock commits.
pub fn fake_sha(seed: u64) -> String {
    let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0xD1B5_4A32_D192_ED03;
    (0..5)
        .map(|_| {
            x ^= x >> 33;
            x = x.wrapping_mul(0xFF51_AFD7_ED55_8CCD);
            x ^= x >> 29;
            format!("{:08x}", x as u32)
        })
        .collect()
}

pub fn stashes() -> Vec<Stash> {
    vec![
        Stash {
            index: 0,
            message: "WIP on kk/ledger-timeout-config: retry budget experiment".into(),
            branch: "kk/ledger-timeout-config".into(),
            age: "20 min ago".into(),
            files: vec![d(
                "src/ledger/retry.ts",
                "@@ -3,7 +3,9 @@ export function backoff(attempt: number) {\n-  return Math.min(200 * 2 ** attempt, 5000);\n+  const base = 200 * 2 ** attempt;\n+  const jitter = Math.random() * base * 0.2;\n+  return Math.min(base + jitter, 5000);\n }\n",
            )
            .around(ctx::STASH_RETRY)],
        },
        Stash {
            index: 1,
            message: "On main: debug logging for webhook signatures".into(),
            branch: "main".into(),
            age: "yesterday".into(),
            files: vec![
                d(
                    "src/webhooks/verify.ts",
                    "@@ -11,6 +11,7 @@ export function verify(sig: string, body: string) {\n   const expected = hmac(secret, body);\n+  console.log(\"webhook sig\", { sig, expected });\n   return timingSafeEqual(sig, expected);\n }\n",
                )
                .around(ctx::STASH_VERIFY),
                d(".env.example", "@@ -4,3 +4,4 @@\n LEDGER_URL=http://localhost:4010\n+DEBUG_WEBHOOKS=1\n"),
            ],
        },
        Stash {
            index: 2,
            message: "On sam/refund-sweeper: try cron syntax".into(),
            branch: "sam/refund-sweeper".into(),
            age: "4 days ago".into(),
            files: vec![d("src/jobs/schedule.ts", "@@ -1,3 +1,3 @@\n-export const SWEEP_EVERY = \"1h\";\n+export const SWEEP_EVERY = \"0 * * * *\";\n")],
        },
    ]
}

pub fn tags() -> Vec<Tag> {
    // Each tag points at a real commit from `commits()`, tagged after it was made, by
    // someone whose initials History already shows (kk KK, sam SM, priya PR).
    let t = |name: &str, sha: String, message: &str, tagger: &str, age: &str, pushed: bool| Tag {
        name: name.into(),
        oid: sha.clone(),
        sha,
        message: message.into(),
        tagger: tagger.into(),
        age: age.into(),
        pushed,
    };
    vec![
        // HEAD: "Read ledger timeout from config" (25 min ago).
        t("v2.32.0-rc.1", "9f3c1e2a7b6d4c0e8f1a2b3c4d5e6f708192a3b4".into(), "Release candidate: configurable ledger timeouts", "kk", "10 min ago", false),
        // "Add idempotency keys to payment intents" (4 hours ago).
        t("v2.31.0", "c7e2f9a1b3d5c7e9f1a3b5c7d9e1f3a5b7c9d1e3".into(), "Idempotency keys for payment intents", "sam", "3 hours ago", true),
        // "Fix rounding in currency conversion" (2 days ago).
        t("v2.30.2", "aa11bb22cc33dd44ee55ff6600112233445566778".into(), "Fix rounding in currency conversion", "priya", "2 days ago", true),
        // "Retry ledger calls on 503" (3 days ago).
        t("v2.30.1", fake_sha(2), "", "kk", "3 days ago", true),
        // "Add /healthz endpoint" (5 days ago).
        t("v2.30.0", fake_sha(4), "Ledger client and /healthz", "sam", "5 days ago", true),
    ]
}

/// A merge of origin/main into the current branch that stopped on conflicts.
pub fn merge_conflicts() -> MergeInProgress {
    MergeInProgress {
        from: "origin/main".into(),
        into: "kk/ledger-timeout-config".into(),
        files: vec![
            ConflictFile {
                path: "src/config/ledger.ts".into(),
                hunks: vec![
                    ConflictHunk {
                        line: 5,
                        ours: "  timeoutMs: z.number().int().positive().default(5000),\n  refundTimeoutMs: z.number().int().positive().optional(),".into(),
                        theirs: "  timeoutMs: z.number().default(8000),".into(),
                        resolution: None,
                    },
                    ConflictHunk {
                        line: 16,
                        ours: "    timeoutMs: env.LEDGER_TIMEOUT_MS && Number(env.LEDGER_TIMEOUT_MS),".into(),
                        theirs: "    timeoutMs: Number(env.LEDGER_TIMEOUT ?? 8000),".into(),
                        resolution: None,
                    },
                ],
            },
            ConflictFile {
                path: ".env.example".into(),
                hunks: vec![ConflictHunk {
                    line: 5,
                    ours: "LEDGER_TIMEOUT_MS=5000\nLEDGER_REFUND_TIMEOUT_MS=15000".into(),
                    theirs: "LEDGER_TIMEOUT=8000".into(),
                    resolution: None,
                }],
            },
        ],
    }
}

pub fn settings() -> Settings {
    Settings {
        layout: Layout::Sidebar,
        review_layout: ReviewLayout::default(),
        compact_files: false,
        // Set, so committing works out of the box (Changes blocks commits without them).
        git_name: "Kim K".into(),
        git_email: "kk@users.noreply.github.com".into(),
        default_branch: "main".into(),
        clone_dir: "~/Code".into(),
        remotes: Vec::new(),
        auto_fetch: false,
        confirm_discard: true,
        confirm_force_push: true,
        diff_font_size: 12,
        show_whitespace: false,
        // Saved in `<config>/guide.json`; the defaults in tests and on a first launch.
        guide: crate::guide::prefs::load(),
        theme_id: crate::theme::DEFAULT_ID.into(),
        custom_themes: Vec::new(),
    }
}
