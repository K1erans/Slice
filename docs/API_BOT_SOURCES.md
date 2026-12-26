# API Bot: Change Sources Deep Dive

This note expands on how API Bot detects external API changes—what goes into **v1**, how each source is parsed and verified safely, what real-world APIs it covers, and why certain sources wait for **v2**.

---

## Why change sources are the hard part

With npm or Cargo, every dependency lives in one registry with an immutable tarball and semver. External APIs are fragmented:

- Some publish clean, versioned **OpenAPI** specs.
- Many only announce breaking changes, rate limits, webhook shifts, and sunset dates in **prose changelogs** or **SDK release notes**.
- Large APIs (Stripe, GitHub, Cloudflare) ship dozens of changes every month—most of which don't touch the 3–10 endpoints a given repo actually calls.
- External feeds and docs are **untrusted input** (prompt-injection risk), so raw feed text must never drive unchecked agent actions.

To keep the rest of API Bot (code-usage impact mapping, triage UI, GitHub issues, org-wide blast radius, and auto-merge handoff) completely independent of where a change came from, every source normalizes into one shared type in `slice-core`.

---

## The common model (`ApiChange`)

Every source adapter produces a list of `ApiChange` items:

| Field | Purpose |
| --- | --- |
| `id` | Stable content hash (`api_id + source + normalized target + change kind`) for deduplication and dismissal tracking |
| `kind` | `breaking` · `deprecation` · `behavior` (rate limits, retries, auth, pricing/quotas) · `additive` |
| `summary` | One-sentence human-readable description |
| `targets` | Concrete symbols/identifiers for deterministic code search: HTTP paths (`POST /v1/refunds`), fields (`charge.source`), headers (`Stripe-Version`), webhook event names (`payment_intent.succeeded`), or SDK symbols |
| `sunset_date` | Optional ISO date (`2027-06-01`) for deprecations and version retirements |
| `evidence` | Exact before/after structural diff (for specs) **or** verbatim quoted excerpt + source URL (for prose feeds) |
| `detection` | `deterministic` (schema diff) or `ai_extracted` (prose feed with verified quote) |

Keeping `targets` structured is what makes **usage filtering** cheap and accurate: Slice runs deterministic code search on the clean default branch first, and only runs a read-only AI impact check when candidates match (or when a prose change has no concrete path/symbol).

---

## v1 sources (what ships first)

v1 combines **one deterministic schema source** with **two high-signal prose/release sources**, plus cross-repo Git support for internal APIs.

### 1. OpenAPI 3.x & Swagger 2.0 (HTTP URL or cross-repo Git)

OpenAPI is the gold standard because **detection uses zero AI** and catches silent spec changes even if the vendor forgot to write a changelog entry.

**What `slice-core` detects deterministically:**
- **Breaking**
  - Path or HTTP method removed
  - New required query/header/path parameter or required request-body property
  - Request parameter/property type narrowed, format tightened, or enum value removed
  - Response property removed, type changed, or became nullable
  - Required response status code removed or changed
  - Authentication scheme or required OAuth scope changed
  - Request/response content type removed (e.g. dropping `application/x-www-form-urlencoded`)
- **Deprecation**
  - `deprecated: true` flipped on an operation, parameter, or schema property
  - Vendor sunset extensions (`x-sunset`, `x-deprecation-date`, `x-deprecated-since`)
- **Additive** (quiet by default unless `notify: all`)
  - New endpoints, new optional parameters/fields, new enum values

**Engineering details & edge cases:**
- **Noise filtering:** Ignore cosmetic-only diffs—description prose tweaks, example payload changes, tag reordering, and key ordering—so teams don't get spammed when a vendor regenerates docs.
- **Canonical snapshot:** Resolve internal `$ref`s and normalize YAML/JSON into a canonical representation before diffing and hashing.
- **Large specs:** Specs like Stripe's or GitHub's are 10–20 MiB. Use conditional HTTP requests (`ETag` / `If-Modified-Since`) so unchanged polls return `304 Not Modified` with zero parsing, enforce a generous size cap (e.g. 25 MiB), and store compressed canonical snapshots.
- **Private / internal APIs via `git_spec`:** Point directly to `{ repo: "org/ledger-service", path: "api/openapi.yaml", ref: "main" }`. Slice fetches it with existing `gh`/SSH credentials—no extra tokens, webhooks, or hosting needed.

### 2. RSS / Atom Changelogs

Even vendors with great OpenAPI specs put critical changes **only** in prose changelogs:
- Sunset / end-of-life dates ("v2024-06-20 retires on 1 September 2027")
- Rate-limit reductions, pagination defaults, and timeout changes
- Webhook retry policy, signing header, or IP allowlist changes
- Auth / TLS / SDK policy changes

**Pipeline (zero hallucination guardrails, matching AutoWiki's reason check):**
1. **Fetch & dedupe (deterministic):** Conditional GET (`ETag` / `Last-Modified`), parse RSS 2.0 / Atom, skip entries whose `<id>`/`<guid>` + content hash were already processed.
2. **Clean & fence (deterministic):** Convert entry HTML to plain Markdown/text, strip boilerplate, and wrap in untrusted-data fences (the same rule [AUTO_WIKI.md](AUTO_WIKI.md) uses for PR text).
3. **Extract & classify (read-only AI job):** Only runs when new entries arrive. Returns structured `ApiChange` objects (`kind`, `summary`, `targets`, `sunset_date`, and a **verbatim quote** from the entry).
4. **Verify quotes (deterministic):** `slice-core` verifies that every returned quote actually appears in the fetched entry before saving. Anything unverified is retried once or dropped—preventing invented breaking changes or hallucinated sunset dates.

### 3. GitHub Releases (Official SDKs & API Repos)

Many APIs have no public OpenAPI spec and no RSS feed—but their official SDK repo on GitHub (`openai/openai-python`, `anthropics/anthropic-sdk-typescript`, `stripe/stripe-node`, `resend/resend-node`, `octokit/rest.js`) publishes detailed release notes for every API change.

**Why GitHub Releases are uniquely valuable in Slice:**
- **Zero extra auth:** Uses Slice's existing GitHub connection (and supports private org SDK repos automatically).
- **Lockfile awareness:** Slice can read the exact SDK version in `package-lock.json`, `Cargo.lock`, `uv.lock`, or `go.mod`, so it only surfaces changes **newer than your installed version** (or warns when a major version retires an API version you're pinned to).
- **Semver signal + release notes:** Major version bumps (`v4 -> v5`) automatically get elevated attention; release notes pass through the same fenced AI extraction + quote verification pipeline as RSS.

### Bonus escape hatch in v1: Manual snapshot drop

For enterprise partners or banks that distribute changes via emailed OpenAPI files, Word docs, or PDFs rather than a public URL:
- Drop a new file into the registered API in Slice.
- If it's OpenAPI/Swagger, Slice diffs it deterministically against the last uploaded snapshot.
- If it's Markdown/text/PDF release notes, Slice runs the same fenced extraction + code-usage mapping against your repo.

---

## Real-world coverage check (v1 sources)

How well do **OpenAPI + RSS/Atom + GitHub Releases + Git specs** cover the APIs teams actually depend on?

| API / Category | OpenAPI | RSS / Atom Changelog | GitHub Releases (SDK/Spec) | v1 Coverage |
| --- | --- | --- | --- | --- |
| **Stripe** | Official repo (`stripe/openapi`) | API changelog + upgrades | `stripe-*` SDKs + `stripe/openapi` | Full (spec + sunsets + SDK) |
| **GitHub** | Official repo (`github/rest-api-description`) | GitHub Changelog RSS | `octokit/*` | Full (spec + changelog) |
| **OpenAI** | Official (`openai/openai-openapi`) | — | `openai-*` SDKs + spec repo | Strong (spec + SDK releases) |
| **Anthropic** | Stainless OpenAPI / SDK repos | Docs changelog / SDKs | `anthropic-sdk-*` | Strong (SDK releases + OpenAPI) |
| **Twilio** | Official (`twilio/twilio-oai`) | Changelog / RSS | `twilio-*` SDKs | Full |
| **Resend** | Official OpenAPI | Changelog | `resend-*` SDKs | Strong |
| **Cloudflare** | Official (`cloudflare/api-schemas`) | Changelog RSS | `cloudflare-*` SDKs | Full |
| **Slack** | Partial (Web API schemas) | Changelog RSS | `slackapi/*` SDKs | Good (RSS + SDK) |
| **Shopify** | GraphQL-first (REST legacy) | Developer Changelog RSS | `shopify/*` SDKs | Partial until GraphQL (v2); RSS covers announcements |
| **Linear** | GraphQL-only (`@linear/sdk`) | Changelog / SDK releases | `linear/linear` SDK releases | Partial until GraphQL (v2); SDK releases cover breaking changes |
| **Internal microservices** | `git_spec` (OpenAPI in private repo) | — | Private repo releases | Full for REST; gRPC/GraphQL in v2 |
| **Legacy / niche SaaS** | Rarely | Sometimes | Sometimes | Partial until HTML docs watcher (v2) or manual drop |

**Takeaway:** The v1 trio covers the vast majority of modern REST/SDK-backed APIs and internal REST services cleanly, with real structural diffs where available and verified prose extraction where specs don't exist. The main gaps—**GraphQL-only APIs** (Shopify, Linear) and **docs-only SaaS** (no OpenAPI, no RSS, no GitHub repo)—are cleanly scoped for v2.

---

## What waits for v2 (and why)

Every deferred source emits the exact same `ApiChange` struct, so adding them later requires no redesign of impact mapping, triage, or auto-merge.

### 1. GraphQL schema diffing (SDL URL, `git_spec`, or introspection)
- **What it adds:** Deterministic breaking-change detection for GraphQL APIs (removed fields/arguments, non-null input added, enum value removed, `@deprecated(reason: ...)` directives).
- **Why v2:** Clean and deterministic, just a separate parser/differ from OpenAPI. *(Note: if your team heavily depends on GraphQL APIs like Shopify or Linear, this is the easiest v2 source to pull forward into v1.)*

### 2. Arbitrary HTML docs page watching
- **What it adds:** Monitoring vendors that only publish a `/changelog` or `/docs/api` web page with no RSS feed or OpenAPI spec.
- **Why v2:** Web scraping is notoriously brittle:
  - Client-rendered SPAs need a headless browser.
  - Anti-bot / Cloudflare challenges break unattended polling.
  - Navbars, timestamps, "last updated" banners, and CSS churn create noisy diffs that burn AI tokens if not carefully stripped.
- **How v2 should do it:** Readability/main-content extraction + optional CSS selector in `.github/slice-apis.yml`, diffing only newly added sections, with clear "couldn't read page (blocked / JS-only)" diagnostics rather than silent failure.

### 3. Protobuf / gRPC & AsyncAPI
- **Protobuf (`.proto` via `git_spec`):** Ideal for internal gRPC services—detects wire-breaking changes (tag number reuse, type change, removed RPC/field).
- **AsyncAPI:** Structured diffing for webhook/event payloads (Kafka, SQS, HTTP webhooks).
- **Why v2:** Straightforward deterministic differs in `slice-core`, better added once the OpenAPI + changelog loop is proven.

### 4. Runtime `Deprecation` & `Sunset` HTTP headers (RFC 8594)
- **What it adds:** Detecting live deprecation headers returned by APIs during local dev or CI tests, even when undocumented.
- **Why v2:** Requires opt-in test/proxy integration rather than polling public/repo sources.

---

## Security, cost & reliability guardrails

Consistent with [AUTO_WIKI.md](AUTO_WIKI.md) and [AUTO_MERGE.md](AUTO_MERGE.md):

1. **Zero AI on unchanged polls:** Conditional HTTP (`ETag` / `Last-Modified`) + content hashing + deterministic OpenAPI diffing mean routine daily checks cost zero AI tokens when nothing changed.
2. **Untrusted text isolation:** External specs, RSS entries, and GitHub release bodies are fenced as untrusted data. AI extraction jobs run strictly read-only with no shell/network write tools.
3. **Quote verification:** Every AI-extracted breaking change or sunset date from a prose feed must carry a verbatim quote verified by `slice-core` against the raw entry.
4. **Safe fetching:** Enforce `https://` by default (opt-in local/private hosts for internal specs), redirect limits, timeouts, and response size caps. Credentials for private endpoints stay in local env vars or Slice's secret store—never in `.github/slice-apis.yml`.
5. **Graceful degradation:** If one source URL fails (404, auth expired, rate limited), only that API shows a warning state with its error and **Try again**; other registered APIs keep checking normally.

---

## Suggested Phase 0 spike (`AB-01`)

Before building UI or storage, run a small quality spike (mirroring AutoWiki's `WK-02` and Auto-merge's `AM-01`):

- Pick **3–4 real APIs** (e.g. Stripe OpenAPI + changelog, GitHub REST + changelog, OpenAI SDK releases, plus one internal/small OpenAPI spec).
- Replay **~15 real historical changes** (mix of breaking changes, deprecations with sunset dates, rate-limit shifts, and noisy additive/cosmetic updates) against 1–2 real repositories.
- Measure:
  1. **Zero false-positive noise** on cosmetic OpenAPI edits.
  2. **Quote-verified extraction accuracy** on prose changelogs / SDK releases (bar: ≥90% breaking/deprecation recall, 0 invented sunset dates).
  3. **Usage-filtering precision** ("Affects us" vs "Not used here") so alerts stay genuinely actionable.
