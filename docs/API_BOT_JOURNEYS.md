# API Bot: End-to-End User Journeys & Gap Check

Walking through seven concrete scenarios against [API_BOT.md](API_BOT.md) to surface missing edge cases, UX seams, and operational traps before implementation starts.

---

## Journey 1: First-time onboarding on a single repository (no server App yet)

**Actor:** Maya, backend developer on `acme/payments-api` (protected `main` branch, GitHub inbox connected, no `slice-api` server App set up yet).

1. Maya opens **More tools → API Bot**. Because no `.github/slice-apis.yml` exists, she sees an empty state with **Scan repository** (primary) and **Add API manually**.
2. She clicks **Scan repository**. Slice creates a clean temporary worktree of `main`, inspects `package.json` / `package-lock.json` and `.env.example`, and offers an optional read-only AI scan for raw HTTP base URLs.
3. Slice shows a checklist:
   - `[x]` **Stripe** (`preset: stripe`, detected via `stripe@17.2.0` in `package-lock.json`; pin `2025-03-31.basil` found in `src/billing/client.ts:14`)
   - `[x]` **Resend** (`preset: resend`, detected via `resend@4.1.0`)
   - `[ ]` **Acme Partner** (raw base URL `https://api.acme.test` found in `src/partners/acme.ts:8` — needs a spec/changelog URL)
4. Maya ticks Stripe and Resend, leaves Acme unticked for now, and clicks **Save locally**.
5. Slice runs an initial baseline fetch: downloads Stripe's OpenAPI spec, records the latest RSS/Release watermarks, and shows **Up to date · Baseline recorded today** (without flooding her with 30 historical changelog entries).
6. Happy with the setup, Maya clicks **Share with repository**. Slice shows the diff of `.github/slice-apis.yml`, notes that `main` is protected, and opens PR #812. While PR #812 is open, her local `apis.yml` stays active with a muted note *"Sharing in pull request #812"*.

### Gaps surfaced
- **Day-0 baseline flood:** The spec doesn't yet explicitly state that the *first* poll for a newly added API records a baseline snapshot/watermark **without** emitting historical alerts (except an optional version-pin check if `pin` is already past a known sunset).
- **Pending share PR state:** Like Auto-merge's **Share this rule**, we need a clear rule that local `apis.yml` stays active (and read-only/marked *"Sharing in PR #N"*) until `.github/slice-apis.yml` lands on `main`.

---

## Journey 2: Org platform lead rolls out an org-wide registry + `slice-api` on `devbox`

**Actor:** Jonas, platform lead for the `acme` GitHub org (15 repositories, already runs `slice-merge` on `devbox`).

1. Jonas opens `acme/.github` in Slice, adds Stripe, OpenAI, an authenticated partner API (`auth_env: ACME_DOCS_TOKEN`), and an internal microservice (`git_spec: { repo: acme/ledger-service, path: api/openapi.yaml }`) to `.github/slice-apis.yml`, and merges it.
2. Jonas opens **Settings → API Bot App**. `Owner` pre-fills `acme` and `Server` pre-fills `devbox` from his existing `slice-merge` setup.
3. He clicks **Create on GitHub**, approves `Slice API Bot (acme)` (`Contents: Read`, `Issues: Read & write`, `Metadata: Read`), and Slice deploys `slice-api` to `devbox` over SSH.
4. On GitHub's install page, Jonas installs `Slice API Bot (acme)` on 12 service repos—*forgetting* to include `acme/.github` and `acme/ledger-service`.
5. Back in Slice, the API Bot status line immediately warns:
   - *"Can't read org registry `acme/.github`: install `Slice API Bot (acme)` on that repository."*
   - *"Can't read `git_spec` `acme/ledger-service`: install `Slice API Bot (acme)` on that repository."*
   - *"Missing secret `ACME_DOCS_TOKEN` on `devbox` for `acme-partner`."*
6. Jonas adds those two repos on GitHub and clicks **Set secret on `devbox`** in Settings (which writes `ACME_DOCS_TOKEN` to `secrets.env` mode `0600` over SSH stdin, never in a command line or repo file). Status turns green: *"API Bot App: running on devbox, last poll 10 s ago."*

### Gaps surfaced
- **Server secret management UX (`auth_env`):** The spec mentions `secrets.env` on the server, but needs a safe Slice UI / CLI flow (`slice-api secret set ACME_DOCS_TOKEN` over SSH stdin) and explicit "Missing secret" diagnostics so users never have to hand-edit server files.
- **Partial installation warnings:** Org-wide registry (`<org>/.github`) and private `git_spec` repos fail silently unless `slice-api` explicitly checks installation access and tells the user which repo is missing from the App's installation list.

---

## Journey 3: Overnight breaking OpenAPI change → Auto-Issue → Morning triage

**Actor:** `slice-api` on `devbox` (at 06:00) and Maya (at 09:00).

1. At 03:00, Stripe publishes a new OpenAPI spec that removes `charges.source` and marks `POST /v1/tokens` as `deprecated: true` with `x-sunset: 2027-06-01`.
2. At 06:00, `slice-api` polls Stripe's OpenAPI spec (`200 OK`, new ETag), canonicalizes it, and deterministically computes 2 actionable `ApiChange` items (ignoring 14 cosmetic description edits).
3. `slice-api` checks which of the 12 installed org repos actually use those endpoints:
   - `acme/marketing-site`: no Stripe dependency → skipped.
   - `acme/checkout-web`: uses `stripe` SDK, **but** deterministic code search on its cached default-branch tree finds zero references to `/v1/tokens`, `tokens.create`, or `charges.source` → marked **Not used here**, **no issue filed**.
   - `acme/billing-api` and `acme/legacy-invoicer`: deterministic search finds matches (`src/billing/tokens.ts`, `src/charges.ts`) → `slice-api` files **one batched GitHub Issue** in each repo (`#412` and `#89`) with the diff, sunset date, `<!-- slice-api:id=... -->` marker, and `api-bot` label.
4. At 09:00, Maya opens Slice on `acme/billing-api`. The **Alerts** inbox shows **1 breaking · 1 deprecation (sunset in 157 days)** linked to `#412`.
5. Slice automatically runs the read-only AI impact job on `billing-api`'s clean `main` worktree, confirming exact affected lines (`src/billing/tokens.ts:42-67` and `src/billing/charges.ts:118`), and offers **Post affected lines to #412** (primary) and **Copy migration brief**.
6. Maya clicks the **Org** tab and sees the blast radius: `billing-api` (Affects us — #412), `legacy-invoicer` (Affects us — #89), `checkout-web` (Not used here).

### Gaps surfaced (critical!)
- **Server-side usage gating before auto-issue:** Right now `API_BOT.md` says `slice-api` "usage-gates" OpenAPI issues on the server, *without specifying how `slice-api` reads repo code on `devbox`!* Checking only `package.json` would know a repo uses Stripe, **not** whether it uses `POST /v1/tokens`—which would spam `checkout-web` with false-positive issues on every Stripe change.
  - **Proposed fix:** Give `slice-api` a lightweight cached default-branch tree/tarball per installed repo on `devbox` (refreshed only when the default-branch SHA moves, using `Contents: Read` it already has) so it can run fast, deterministic `slice-core` path/symbol search on the server before filing any issue. This also makes org-wide blast radius much sharper without GitHub Code Search rate limits!

---

## Journey 4: Prose RSS changelog / SDK release overnight (no OpenAPI diff)

**Actor:** `slice-api` on `devbox` (at 06:00) and Maya (at 09:00).

1. Slack posts an RSS changelog entry: *"Starting 2027-05-01, legacy webhook signing secret v0 will be retired. Also: new emoji picker API in beta."*
2. Meanwhile, `openai/openai-python` publishes release `v2.0.0` (major semver bump with breaking client constructor changes).
3. At 06:00, `slice-api` fetches both feeds:
   - For **`openai-python` `v2.0.0`**: deterministic lockfile check confirms `acme/ai-worker` has `openai==1.58.1` pinned → major version bump is high-signal, so `slice-api` auto-files an issue on `acme/ai-worker`.
   - For **Slack RSS**: `slice-api` sees deterministic urgency keywords (`retired`, `2027-05-01`), **but** without AI it cannot yet prove whether this prose entry affects `acme/billing-api` or is about an unrelated Slack product (e.g., Slack Huddles).
4. At 09:00, Maya opens Slice. The Slack entry sits under **Needs check** (badge on API Bot). Slice runs the fenced, quote-verified AI extraction + code-usage check on `billing-api`, verifies the verbatim quote *"legacy webhook signing secret v0 will be retired"*, finds `src/slack/verify.ts:19` uses `v0`, promotes it to **Affects us — deprecation**, and Maya clicks **Create GitHub Issue** (or Slice auto-files it once confirmed if configured).

### Gaps surfaced (critical!)
- **Auto-issue policy for unverified prose RSS entries:** Filing GitHub Issues automatically on raw keyword hits (`"deprecated"`, `"breaking"`) in an RSS feed *before* AI extraction and usage filtering will create spam whenever a large vendor announces changes to products you don't use.
  - **Proposed fix:** Split auto-issue rules cleanly by precision:
    - **Server auto-files immediately (24/7):** (a) Deterministic OpenAPI / `git_spec` breaking or deprecation diffs that pass server-side code search, and (b) Major semver SDK GitHub Releases when the repo's lockfile pins an older major version.
    - **Prose RSS / minor SDK releases:** Server fetches and flags them as **Needs AI review**; issues are filed only *after* quote-verified AI + code-usage check confirms `Affects us` (one-click in Slice in v1, or 24/7 once server API-key AI jobs land).

---

## Journey 5: Teammate without Slice closes or fixes an auto-filed issue

**Actor:** Alice (does not use Slice) and Maya (uses Slice).

1. Alice sees Issue #412 opened by `Slice API Bot[bot]` on `acme/billing-api`.
2. **Path A (fixed):** Alice merges PR #415 with `Closes #412`. Next morning Maya opens Slice—she should see that alert moved out of **Affects us** into **Resolved (#412)** rather than still nagging her as unread.
3. **Path B (false positive):** Alice comments *"We only reference `/v1/tokens` in a dead test fixture"* and closes #412 as `not planned`. `slice-api` sees #412 is closed and never reopens it; Maya's Slice inbox reflects it as **Closed on GitHub (#412)**.
4. **Path C (dismissed in Slice first):** On another alert with open Issue #420, Maya clicks **Dismiss** in Slice with note *"Migrating off this provider next month"*. Slice offers a checkbox (ticked by default): **`[x]` Also close #420 on GitHub with this note**.
5. **Path D (ignored until sunset nears):** Issue #412 stays open for 4 months. When `2027-06-01` is 30 days away (and again at 7 days), `slice-api` posts a single reminder comment (*"Sunset in 30 days"*) and adds a `sunset-soon` label so it doesn't stay buried on page 4 of GitHub Issues.

### Gaps surfaced
- **Two-way Issue ↔ Triage sync:** The spec tracked dismissing locally and not reopening closed issues, but didn't specify (a) syncing a GitHub issue closure back into Slice's inbox as **Resolved / Closed**, or (b) offering to close an auto-filed GitHub issue when dismissing in Slice.
- **Sunset reminder escalation:** Deprecations are often announced 6–12 months out; a single auto-filed issue goes stale without a 30-day / 7-day reminder comment or label bump while the issue remains open.

---

## Journey 6: Private partner API emailed as a file on a remote SSH repository

**Actor:** Maya, working in a **remote repository** on `devbox:/srv/payments` (source code never leaves `devbox`).

1. An enterprise payment bank has no public OpenAPI URL and emails `bank-openapi-v3.2.yaml` to the team.
2. Maya opens API Bot in Slice on the remote repo and drops `bank-openapi-v3.2.yaml` onto the `bank-payments` API entry.
3. Slice validates and diffs `v3.2` against the previous saved snapshot `v3.1`, then sends only the resulting `ApiChange` targets over SSH to `devbox` so deterministic search and the read-only AI impact job run on `devbox` (obeying [REMOTE.md](REMOTE.md)—no repo files ever copied to Maya's laptop).
4. **Question that pops up:** Maya's teammate Sam opens `payments` in Slice on his laptop. Can Sam see `bank-openapi-v3.2.yaml`? If manual snapshots live only in Maya's `~/.config/slice/`, Sam won't see them—unless the team either commits vendor specs to a repo path (`git_spec` pointing to `docs/vendor-specs/bank-openapi.yaml` inside their own repo!) or treats manual drop as local-only.

### Gaps surfaced
- **Better team pattern for emailed partner specs:** Calling out **in-repo `git_spec`** (pointing `git_spec` to a path inside the *same* repository, e.g. `vendor/specs/bank-openapi.yaml`) lets teams commit emailed partner specs in a PR so both `slice-api` and every teammate get diffs and history automatically—while manual drop remains a quick local/offline workflow.
- **Remote repo rule for manual drops:** Explicitly state that manual snapshot drops send the *external* spec/targets to the repo host, never pulling repo code to the laptop.

---

## Journey 7: Failure modes — flapping vendor spec, broken org manifest, and incident pause

**Actor:** Jonas and `slice-api` on `devbox`.

1. **Broken/truncated vendor spec:** A vendor's docs deploy glitches and their `openapi.yaml` URL briefly returns either an HTTP 200 HTML maintenance page or a truncated spec missing 80% of its endpoints.
   - Without a guardrail, `slice-api` would think 300 endpoints were deleted and file massive bogus breaking-change issues across the org!
   - **Guardrail needed:** Validate parsed OpenAPI structure and apply a **sanity circuit-breaker** (e.g., if >50% of paths vanish in a single poll, hold the diff as **Suspicious spec drop — confirm before filing issues** rather than auto-filing).
2. **Broken `<org>/.github` manifest:** Someone pushes a YAML typo to `acme/.github`'s `.github/slice-apis.yml`.
   - `slice-api` stops polling *org-inherited* entries, records the exact file + line error in its status/log (shown as a coral callout in Slice), and **continues polling valid repo-local `.github/slice-apis.yml` entries** without crashing.
3. **Emergency pause:** A vendor starts flapping their feed every hour. Jonas clicks **Pause `stripe`** (or **Pause everything**) in Slice. `slice-api` stops polling and stops filing issues immediately, showing a warning banner (*"API Bot is paused by jonas · 5 min ago"*).

### Gaps surfaced
- **Suspicious spec-drop circuit breaker:** Essential before enabling 24/7 auto-issues! A vendor CDN glitch or truncated YAML must never trigger a storm of fake breaking-change issues.
- **Per-API pause:** `slice-merge` supports pausing *one repo* or *everything*; for `slice-api`, pausing **one noisy API** (e.g. `slice-api pause --api stripe`) in addition to one repo or everything is much more useful when a single vendor feed breaks.

---

## Summary of gaps uncovered (to fold into `API_BOT.md`)

| # | Gap found | Proposed fix |
| --- | --- | --- |
| 1 | **Day-0 baseline flood** (Journey 1) | First poll for a newly added API records snapshots/watermarks without alerting on past history (only checking active version-pin sunsets). |
| 2 | **Pending share PR state** (Journey 1) | Keep local `apis.yml` active and marked *"Sharing in PR #N"* until `.github/slice-apis.yml` merges to default branch. |
| 3 | **Server secret setup & partial App install warnings** (Journey 2) | Add `slice-api secret set <NAME>` over SSH stdin + explicit warnings when `acme/.github`, a `git_spec` repo, or a referenced `auth_env` is missing on the server. |
| 4 | **Server-side usage gating before auto-issue** (Journey 3) | Cache a lightweight default-branch file tree/tarball per installed repo on `devbox` (updated only on default-branch SHA change) so `slice-api` runs deterministic path/symbol search before filing OpenAPI issues. |
| 5 | **Prose RSS auto-issue spam risk** (Journey 4) | Server auto-files immediately only on high-precision deterministic signals (usage-matched OpenAPI/`git_spec` diffs + lockfile-matched major SDK releases). Prose RSS entries queue as **Needs AI review** until quote-verified AI confirms `Affects us`. |
| 6 | **Two-way Issue ↔ Triage sync & sunset reminders** (Journey 5) | Sync GitHub issue closures back into Slice as **Resolved/Closed**; offer to close open auto-filed issues when dismissing in Slice; add 30-day and 7-day sunset reminder comments on still-open issues. |
| 7 | **Same-repo `git_spec` & remote-host rule** (Journey 6) | Support `git_spec` pointing to a path inside the same repo (great for team-shared partner specs) and explicitly keep remote-repo code on the host during manual snapshot drops. |
| 8 | **Flapping/truncated spec circuit breaker & per-API pause** (Journey 7) | Hold >50% sudden endpoint drops for human confirmation instead of auto-filing; support `slice-api pause --api <id>` alongside repo and `--all` pauses. |
