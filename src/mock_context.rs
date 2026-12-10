//! The unchanged code around the mock diffs' hunks, so diffs can expand it.
//!
//! Each list is `FileDiff::around`'s pieces: the lines before the first hunk,
//! between each pair of hunks, and after the last. The hunks' own lines are woven
//! in, and a test (`views::diff` model checks) holds every piece to its hunk
//! headers, so a piece here must be exactly as long as the gap the `@@` numbers
//! leave.

// ---------------------------------------------------------------------------
// Changes (kk/ledger-timeout-config, uncommitted)

/// `src/config/ledger.ts`: the hunk is the whole file but a local default.
pub const CHANGES_CONFIG: &[&str] = &[
    "",
    r#"
/** What the ledger client gets in tests and local runs without an env. */
export const localLedgerConfig: LedgerConfig = LedgerConfig.parse({
  baseUrl: "http://localhost:4010",
});"#,
];

/// `src/ledger/client.ts`: 21 lines above, 15 between, the export below.
pub const CHANGES_CLIENT: &[&str] = &[
    r#"import { loadLedgerConfig, type LedgerConfig } from "../config/ledger";
import type { Money } from "../money";
import { LedgerError } from "./errors";

export interface RequestOpts {
  /** Overrides the configured timeout for this call, in ms. */
  timeoutMs?: number;
}

export interface ChargeReceipt {
  id: string;
  status: "captured" | "pending";
}

export interface RefundReceipt {
  id: string;
  status: "booked" | "pending";
}

/** Talks to the ledger service over HTTP. One per process: see `ledger` below. */
export class LedgerClient {"#,
    r#"  }

  async get<T>(path: string): Promise<T> {
    const res = await fetch(new URL(path, this.config.baseUrl), {
      signal: AbortSignal.timeout(this.config.timeoutMs),
    });
    if (!res.ok) throw new LedgerError(res.status, await res.text());
    return res.json() as Promise<T>;
  }

  async charge(paymentId: string, amount: Money): Promise<ChargeReceipt> {
    return this.post("/charges", { paymentId, amount });
  }

  /** Refunds settle asynchronously; the receipt says `pending` until they do. */"#,
    r#"
export const ledger = new LedgerClient(loadLedgerConfig(process.env));"#,
];

/// `.env.example`.
pub const CHANGES_ENV: &[&str] = &[
    "# Copy to .env for local runs. Never commit real secrets.\nDATABASE_URL=postgres://localhost/payments",
    "STRIPE_WEBHOOK_SECRET=whsec_replace_me\nREDIS_URL=redis://localhost:6379\nLOG_LEVEL=info",
];

// ---------------------------------------------------------------------------
// PR #1482 "Move refunds onto the ledger service"

/// `src/refunds/service.ts`: six lines between the hunks.
pub const PR_SERVICE: &[&str] = &[
    "",
    r#"  /** Refunds already booked for a payment, newest first. */
  async list(paymentId: string) {
    const payment = await this.payments.get(paymentId);
    return payment.refunds;
  }

"#,
    "",
];

/// `src/ledger/client.ts`: 21 lines above the new `refund()`.
pub const PR_CLIENT: &[&str] = &[
    r#"import { z } from "zod";
import type { LedgerConfig } from "../config/ledger";
import { type Money, toMinorUnits } from "../money";
import { LedgerError } from "./errors";

export const RefundReceipt = z.object({
  id: z.string(),
  paymentId: z.string(),
  amount: z.number().int(),
  status: z.enum(["booked", "settled"]),
});
export type RefundReceipt = z.infer<typeof RefundReceipt>;

/** Per-request options: `timeoutMs` overrides the configured timeout. */
type PostOptions = { timeoutMs?: number };

export class LedgerClient {
  constructor(private readonly config: LedgerConfig) {}

  /** Captures `amount` against a payment. */
  async charge(paymentId: string, amount: Money) {"#,
    "",
];

/// `src/events/types.ts`.
pub const PR_EVENTS: &[&str] = &[
    r#"// Event names are checked against the bus schema in CI (`npm run check:events`).
import type { RefundReceipt } from "../ledger/client";
import type { Money } from "../money";

/** Every event the payments service emits, by name. */
export type EventName =
  | "payment.created""#,
    r#"  "payment.created": { paymentId: string; amount: Money };
  "payment.captured": {
    paymentId: string;
    capturedAt: string;
  };"#,
    r#"
export type Handler<E extends EventName> = (payload: EventMap[E]) => void | Promise<void>;"#,
];

/// `package-lock.json`: the rest of the lockfile under the version bump.
pub const PR_LOCKFILE: &[&str] = &[
    "",
    r#"    "": {
      "name": "payments-api",
      "dependencies": {
        "pg": "^8.13.1",
        "zod": "^3.23.8"
      },
      "devDependencies": {
        "typescript": "^5.6.3",
        "vitest": "^2.1.8"
      }
    },
    "node_modules/pg": {
      "version": "8.13.1",
      "resolved": "https://registry.npmjs.org/pg/-/pg-8.13.1.tgz",
      "integrity": "sha512-OUir1A0rPNZlX//c7ksiu7crsGZTKSOXJPgtNiHGIlC9H0lO+NC6ZDYksSgBYY/thSWhnSRBv8w1lieNNGATNQ==",
      "license": "MIT",
      "dependencies": {
        "pg-connection-string": "^2.7.0",
        "pg-pool": "^3.7.0",
        "pg-protocol": "^1.7.0"
      }
    },
    "node_modules/zod": {
      "version": "3.23.8",
      "resolved": "https://registry.npmjs.org/zod/-/zod-3.23.8.tgz",
      "integrity": "sha512-XBx9AXhXktjUqnepgTiE5flcKIYWi/rme0Eaj+5Y0lftuGBq+jyRu/md4WnuxqgP1ubdpNCsYEYPxrzVHD8d6g==",
      "license": "MIT",
      "funding": {
        "url": "https://github.com/sponsors/colinhacks"
      }
    }
  }
}"#,
];

/// `test/refunds/service.test.ts`: the helpers under the tests.
pub const PR_TEST: &[&str] = &[
    "",
    r#"
function payments() {
  const payment = { id: "pay_1", status: "captured", amount: eur(50), refunds: [] };
  return { get: vi.fn().mockResolvedValue(payment) } as any;
}

function eur(amount: number) {
  return { amount, currency: "EUR" as const };
}"#,
];

// ---------------------------------------------------------------------------
// History and stashes

/// `src/money/convert.ts` ("Fix rounding in currency conversion").
pub const COMMIT_CONVERT: &[&str] = &[
    r#"import type { Money } from "./types";

/** ISO 4217 minor-unit exponents that aren't 2. */
const MINOR_UNIT_EXPONENT: Record<string, number> = { JPY: 0, KRW: 0, BHD: 3, KWD: 3 };

/** `m.amount` in the currency's smallest unit (cents, yen, fils). */
export function toMinorUnits(m: Money): number {"#,
    r#"
export function fromMinorUnits(minor: number, currency: string): Money {
  const exp = MINOR_UNIT_EXPONENT[currency] ?? 2;
  return { amount: minor / 10 ** exp, currency };
}"#,
];

/// `src/ledger/retry.ts` (stash@{0}).
pub const STASH_RETRY: &[&str] = &[
    "/** Delay before retry `attempt` (0-based), in ms: exponential, capped at 5 s. */\nexport function backoff(attempt: number) {",
    r#"
export async function withRetries<T>(fn: () => Promise<T>, retries = 2): Promise<T> {
  for (let attempt = 0; ; attempt++) {
    try {
      return await fn();
    } catch (err) {
      if (attempt >= retries) throw err;
      await new Promise((r) => setTimeout(r, backoff(attempt)));
    }
  }
}"#,
];

/// `src/webhooks/verify.ts` (stash@{1}).
pub const STASH_VERIFY: &[&str] = &[
    r#"import { createHmac } from "node:crypto";
import { timingSafeEqual } from "./compare";

const secret = process.env.STRIPE_WEBHOOK_SECRET ?? "";

function hmac(key: string, body: string): string {
  return createHmac("sha256", key).update(body).digest("hex");
}

export function verify(sig: string, body: string) {"#,
    "",
];
