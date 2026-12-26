# API Bot spec

**Status: v1 implemented** (`slice-core::api_bot`, `crates/slice-app-kit`, `crates/slice-api`, desktop `src/api_bot/`, `src/views/api_bot/`, and **Settings → Server Apps**).

API Bot is **Dependabot for external APIs**. A team registers the external and internal APIs a repository (or organization) depends on. A small self-hosted App polls those APIs around the clock for breaking changes, deprecations, sunset dates, and SDK shifts; Slice maps each detected change to the exact lines of your code that use it, shows the blast radius across your organization, and lets you triage alerts, file GitHub issues, or hand a migration brief to a coding tool.

This spec replaces the API Bot item in section 4 of the [implementation checklist](IMPLEMENTATION_CHECKLIST.md). For a deep dive into how change sources are parsed, verified, and diffed, see [API Bot change sources](API_BOT_SOURCES.md); for walkthroughs and edge-case validation, see [API Bot user journeys](API_BOT_JOURNEYS.md). Each ticket below should be one small pull request.

---

## Decisions

| # | Decision |
| --- | --- |
| 1 | Registered APIs live in `.github/slice-apis.yml` on the **default branch**, edited in Slice with a diff preview and commit or PR. Teams can start with a device-local `apis.yml` and **Share with repository** when ready; while a share PR is open, local `apis.yml` stays active and marked *"Sharing in pull request #N"*. |
| 2 | Registration combines a **built-in/open catalog of presets** (`preset: stripe`) with **direct source URLs**, **cross-repo or same-repo Git specs** (`git_spec` for internal APIs and team-shared partner specs), and **manual snapshot drops** for emailed partner docs. |
| 3 | **Org-wide registry & blast radius are in v1.** An organization's `.github` repository can hold `.github/slice-apis.yml`; individual repositories inherit those definitions and can narrow scope, pin versions, or add repo-only APIs. |
| 4 | **v1 change sources:** OpenAPI 3.x / Swagger 2.0 (URL or `git_spec`), RSS / Atom changelogs, and GitHub Releases (official SDKs & API repos), plus manual snapshot drops. GraphQL, Protobuf/gRPC, AsyncAPI, and HTML docs scraping wait for v2 ([details](API_BOT_SOURCES.md)). |
| 5 | **Filter by actual code usage by default.** Changes that don't touch endpoints, webhook events, or SDK symbols used in the repository collapse under **Not used here**, keeping the main inbox high-signal. On the server, `slice-api` keeps a lightweight cached default-branch tree per installed repo (refreshed only on default-branch SHA change) to run deterministic usage-gating and org blast radius without cloning repos onto laptops. |
| 6 | **Deterministic code first, read-only AI second.** OpenAPI diffs and call-site searches run in `slice-core` without AI. AI runs read-only on a clean copy of the default branch (on the repository's host—obeying [REMOTE.md](REMOTE.md), including for manual snapshot drops) to classify prose feeds and confirm real code impact with clickable `file:line` citations. |
| 7 | **24/7 deterministic polling and automatic issue filing run in a separate self-hosted server App (`slice-api`) in v1**, keeping external HTTP parsing isolated from `slice-merge`'s merge-to-main permissions (`Contents: Read`, `Issues: Read & write`, `Metadata: Read`). Shared GitHub App auth, manifest install, `systemd`/`launchd`, SSH deploy, pause/status/log, and Settings UI state machine are extracted into `crates/slice-app-kit` so `slice-merge` and `slice-api` reuse the same runtime. Desktop-only polling works as a zero-setup fallback. |
| 8 | **Auto-issue precision split & anti-spam guardrails.** The server App auto-files deduplicated GitHub Issues 24/7 only on high-precision deterministic signals (usage-matched OpenAPI/`git_spec` diffs and lockfile-matched major SDK releases), with a Day-0 baseline rule (first poll records snapshots/watermarks without flooding past history), a >50% sudden endpoint-drop circuit breaker, and per-API pause (`--api <id>`). Prose RSS / minor SDK entries queue as **Needs AI review** until quote-verified AI + code impact confirms `Affects us` in Slice. |
| 9 | **Two-way GitHub Issue ↔ Slice triage sync & sunset reminders.** Closing an auto-filed issue on GitHub marks the alert **Resolved / Closed** in Slice (and `slice-api` never reopens it); dismissing in Slice offers to close the open GitHub issue with your note. Still-open sunset issues receive a single reminder comment at 30 days and 7 days before sunset (`sunset-soon` label). |
| 10 | **External specs and feeds are untrusted input; secrets never enter Git.** Prose entries are fenced as data, AI jobs have no write or network tools, and every AI-extracted breaking change or sunset date must carry a verbatim quote verified by `slice-core`. `.github/slice-apis.yml` stores only secret variable names (`auth_env`, rejecting literal tokens); server secrets are piped over SSH stdin (`slice-api secret set`) to mode `0600`. |
| 11 | **v1 output is automatic GitHub Issues + in-app triage + migration brief.** Automated migration PRs and **Auto-merge handoff** (`api-bot/<api>` branch, `api-bot` label, and `.github/slice-merge.yml` rules) wait for **v2**. |

---

## User stories

A **maintainer** sets up the server App and maintains `.github/slice-apis.yml`. A **developer** triages alerts and updates code in Slice. An **org lead** manages the org-wide registry and tracks blast radius across repositories. A **teammate** sees filed GitHub issues without installing Slice.

| # | Story | Tickets |
| --- | --- | --- |
| **Registration & discovery** | | |
| AB-US-01 | As a developer, I want Slice to scan my repository's lockfiles and code to suggest external APIs to register, so onboarding takes seconds. | AB-11 |
| AB-US-02 | As a maintainer, I want to register popular APIs by preset name (`stripe`, `github`, `openai`) and custom/internal APIs by OpenAPI URL, RSS feed, GitHub release repo, or private `git_spec`. | AB-02, AB-03, AB-17 |
| AB-US-03 | As a maintainer, I want to store registered APIs in `.github/slice-apis.yml` and review changes via diff and PR, so the whole team shares one source of truth. | AB-02, AB-17 |
| AB-US-04 | As an org lead, I want to register shared vendor APIs once in `<org>/.github` and let individual repos inherit or override them, so we don't duplicate config across 20 repos. | AB-04, AB-14 |
| **Detection & 24/7 polling** | | |
| AB-US-05 | As a maintainer, I want breaking OpenAPI changes and deprecations detected deterministically without burning AI tokens on unchanged polls or cosmetic doc edits. | AB-05, AB-06 |
| AB-US-06 | As a developer, I want RSS changelogs and SDK GitHub Releases monitored for breaking changes, rate-limit shifts, and sunset dates, with verbatim quotes I can verify. | AB-07, AB-12 |
| AB-US-07 | As a maintainer, I want a self-hosted App on my server polling APIs 24/7 and automatically opening GitHub issues for breaking changes and deprecations while my laptop is closed, with status, pause, logs, and upgrades controlled from Slice over SSH. | AB-08, AB-09, AB-10 |
| AB-US-08 | As a developer working with an enterprise partner who emails OpenAPI files or release notes, I want to drop a snapshot manually and diff it against the previous one. | AB-18 |
| **Impact mapping & org blast radius** | | |
| AB-US-09 | As a developer, I want alerts filtered by whether my repository actually calls the changed endpoint, webhook, or SDK symbol, with clickable `file:line` citations. | AB-13, AB-16 |
| AB-US-10 | As an org lead, I want to click a breaking change or sunset notice and see every repository in my organization affected by it (blast radius). | AB-14, AB-16 |
| **Triage & action** | | |
| AB-US-11 | As a developer, I want one inbox of actionable API changes with sunset countdowns, exact diffs, and **Dismiss**, **Create GitHub Issue**, and **Copy migration brief** actions. | AB-15, AB-16, AB-19 |
| AB-US-12 | As a maintainer, I want a broken `.github/slice-apis.yml` or a failing vendor URL to surface clearly without stopping checks for other APIs. | AB-02, AB-09, AB-16 |

---

## Terms

- **Registry:** `.github/slice-apis.yml` on the default branch of a repository or of `<org>/.github`.
- **Preset:** a built-in catalog entry (such as `stripe`) mapping a well-known API name to its official spec, changelog, and SDK release sources.
- **Source:** one concrete upstream feed for an API (`openapi`, `git_spec`, `changelog_rss`, `sdk_releases`, or `manual_snapshot`).
- **Snapshot:** the stored canonical spec or last-seen feed watermark that new polls diff against.
- **Change (`ApiChange`):** one normalized breaking change, deprecation, behavioral shift, or additive update emitted by any source.
- **Impact verdict:** how a change affects a specific repository: **Affects us — breaking**, **Affects us — deprecation**, **Relevant**, **Not used here**, or **Needs check** (waiting for AI verification in Slice).
- **Blast radius:** the list of repositories in an organization that depend on a changed API, combining exact `file:line` matches (for repos open in Slice) with manifest/SDK matches (for uncloned GitHub repos).
- **API Bot App (`slice-api`):** the self-hosted GitHub App running on your server that polls registered APIs 24/7.

---

## Manifest format (`.github/slice-apis.yml`)

The same schema works in a repository's `.github/slice-apis.yml`, in `<org>/.github`'s `.github/slice-apis.yml`, and in a device-local `apis.yml`.

```yaml
version: 1
poll_interval_hours: 6                # default 6; minimum 1, maximum 168
auto_issue: true                      # default true; set false for in-app alerts only

apis:
  - id: stripe
    preset: stripe                    # built-in catalog preset
    pin: "2025-03-31.basil"           # optional pinned API version / header
    scope: ["src/billing/**"]         # optional path hint; Slice also scans the repo
    notify: breaking_and_deprecations # breaking | breaking_and_deprecations | all
    # auto_issue: true                # optional per-API override

  - id: acme-partner
    name: Acme Payments
    sources:
      - openapi: https://docs.acme.test/openapi.yaml
      - changelog_rss: https://docs.acme.test/changelog.xml
      - sdk_releases: github:acme/acme-node
    auth_env: ACME_DOCS_TOKEN         # env var / Slice secret name — never commit keys

  - id: internal-ledger
    name: Ledger Service
    sources:
      - git_spec:
          repo: acme/ledger-service   # omit repo (or name this repo) for a same-repo spec
          path: api/openapi.yaml
          ref: main
```

`auth_env` accepts only an environment variable name (`^[A-Z][A-Z0-9_]*$`); the parser rejects literal bearer tokens or API keys so secrets can never be committed by accident.

### Org-wide inheritance (`<org>/.github`)

When a repository belongs to a GitHub organization that has `<org>/.github`'s `.github/slice-apis.yml` on its default branch:

1. **Org entries are inherited** by every repository in the org (or every repo matching an optional `repos: ["billing-*", "!*-archive"]` glob on the org entry).
2. **Repo entries override by `id`:** a repository can override `pin`, `scope`, `notify`, or add extra `sources` for an org-defined `id`, or set `disabled: true` if that repo does not use that API.
3. **Repo-only APIs** (new `id`s) append cleanly alongside inherited org APIs.
4. **Trust & safety:** just like `.github/slice-wiki.yml`, Slice shows a repository or org manifest for review on first read and whenever its content hash changes, and a shared file can never lower `poll_interval_hours` below the device/server minimum or enable local-network URLs without explicit approval.
5. **Broken files:** a syntax error, unknown key, invalid URL, or duplicate `id` names its exact line and blocks only that file (a broken repo file does not break other repos on the server App).

---

## How API Bot works

### 1. Onboarding & auto-discovery

Open **More tools → API Bot** in any repository:
- If `.github/slice-apis.yml` (or `<org>/.github`'s file) already exists, Slice loads it and displays its APIs.
- Otherwise, Slice offers **Scan repository** (primary action) alongside **Add API manually**:
  1. **Deterministic scan** on a clean copy of the default branch: reads manifests/lockfiles (`package.json`, `Cargo.toml`, `pyproject.toml`, `go.mod`, `Gemfile`, `pom.xml`) and `.env.example`, matching known SDKs against the built-in preset catalog.
  2. **Optional AI scan** (read-only, user-confirmed): searches for direct HTTP base URLs (`api.stripe.com`, `api.openai.com`), `Api-Version` headers, and webhook handlers without an official SDK.
  3. **Confirm checklist:** tick the APIs you want to track, review detected version pins/scopes, and save locally (`apis.yml`) or **Share with repository** (`.github/slice-apis.yml` via diff + commit/PR).
- **Day-0 baseline:** the very first poll of a newly registered API records the initial OpenAPI snapshot and latest RSS/Release watermarks **without** alerting on historical entries (only flagging active version-pin sunsets if `pin` is set).
- **Pending share PR:** when **Share with repository** opens a PR on a protected branch, local `apis.yml` stays active and locked with *"Sharing in pull request #N"* until the PR merges to the default branch (mirroring Auto-merge's **Share this rule**).

### 2. Detection: 24/7 self-hosted App + desktop fallback

| Capability | Self-hosted `slice-api` App (recommended) | Desktop-only fallback (no server App) |
| --- | --- | --- |
| When polling runs | Every `poll_interval_hours` (default 6 h), 24/7 while laptops are closed | When Slice opens (catch-up) + manual **Check now** |
| OpenAPI / `git_spec` diffing | Full deterministic structural diff on server (`slice-core`), with >50% sudden endpoint-drop circuit breaker | Full deterministic structural diff on desktop (`slice-core`), with same circuit breaker |
| RSS / GitHub Releases fetch | Fetched & deduped 24/7 on server; lockfile-matched **major SDK releases** auto-file an issue; **prose RSS / minor releases** queue as **Needs AI review** | Fetched & deduped on desktop |
| Automatic GitHub Issues | Filed and updated automatically for high-precision deterministic matches (usage-gated via server code cache; idempotent HTML marker; respects closures and pause) | One-click **Create GitHub Issue** in Slice |
| AI prose extraction (quote-verified) | Queued as **Needs AI review** until Slice opens (or server AI jobs in Later) | Runs in Slice via Claude Code / Codex |
| `file:line` code-usage impact check | Deterministic usage check 24/7 on server; AI verification & `file:line` enrichment in Slice on the repo's host | Runs in Slice on the repo's host |
| Org-wide blast radius | Deterministic search across cached default-branch trees of all installed org repos | Reads `<org>/.github` + repo manifests via `gh`, plus on-demand GitHub Code Search |
| Pause granularity | One API (`--api <id>`), one repository, or `--all` | Manual pause per repository |

#### Why `slice-api` is a separate App—and how it reuses `slice-merge`'s code

`slice-api` stays a **separate GitHub App and binary** from [the merge App](MERGE_APP.md) for least privilege: `slice-merge` holds write + merge-to-main permissions, whereas `slice-api` fetches untrusted external HTTP URLs and holds only `Contents: Read`, `Issues: Read & write`, and `Metadata: Read`. Issues appear from `Slice API Bot[bot]`, teams can adopt API Bot without granting merge rights, and pausing merges during a deploy freeze never blinds API monitoring.

To avoid duplicating infrastructure, shared server App code (`auth`, `install`, `service`, `setup`, `github`, `state`, `status` — roughly 60–70% of `crates/slice-merge`) is extracted into **`crates/slice-app-kit`**, and Slice's desktop SSH/manifest/Settings state machine (`src/github/merge_app.rs`, `src/remote/merge_app.rs`, `src/views/settings/merge_app.rs`) is parameterized by `AppKind` (`Merge` vs `ApiBot`). Setting up `slice-api` pre-fills your existing server host (e.g. `devbox`).

#### Server diagnostics & secrets

- **Private spec secrets (`auth_env`):** Slice offers **Set secret on `<server>`** (calling `slice-api secret set <NAME>` over SSH stdin to write `secrets.env` mode `0600`) and flags any missing `auth_env` referenced by an active API.
- **Partial App installation warnings:** `slice-api` explicitly checks access to `<org>/.github` and any referenced `git_spec` repository, warning in Slice if the GitHub App isn't installed on them yet.
- **Truncated / flapping spec circuit breaker:** if a single poll drops >50% of an API's endpoints or returns invalid OpenAPI structure, `slice-api` holds the diff as *"Suspicious spec drop — confirm before filing issues"* instead of overwriting the snapshot or filing bogus issues.

### 3. Code-usage impact mapping & org blast radius

When new `ApiChange` items arrive for a registered API:

1. **Deterministic code search (no AI):**
   - **On the server (`slice-api`):** maintains a lightweight cached default-branch tree per installed repository on `devbox` (refreshed only when the default-branch SHA changes, via `Contents: Read`) and greps for changed endpoint paths, field/webhook names, and SDK symbols before deciding whether a repository is affected.
   - **On desktop / remote repo host:** runs the same `slice-core` search on a clean temporary copy of the default branch (matching [AUTO_WIKI.md](AUTO_WIKI.md) WK-05). For manual snapshot drops on a [remote repository](REMOTE.md), Slice sends only the external spec/targets to the repo host—never copying repo source code to the laptop.
   - If a deterministic OpenAPI change touches a specific endpoint and zero files reference that endpoint, its prefix, or a dynamic client wrapper, it is marked **Not used here** without spending AI tokens.
2. **Read-only AI impact check:** for candidate matches (or broad behavioral changes like rate limits/auth shifts with no single path), run one read-only AI job on the repo's host. It returns:
   - Verdict: `Affects us — breaking`, `Affects us — deprecation`, `Relevant`, or `Not used here`.
   - Exact `file:line` call sites (verified to exist at the default-branch commit by `slice-core`, just like AutoWiki's source check).
   - A concise explanation of *why* those lines are impacted and what needs to change.
3. **Org-wide blast radius:**
   - **With `slice-api` on `devbox`:** shows deterministic endpoint/symbol match results across **every installed org repository** (including repos not cloned on your laptop), upgraded with AI-verified `file:line` call sites for repos opened in Slice.
   - **Desktop-only fallback (no server App):** reads each non-archived org repo's `.github/slice-apis.yml` and package manifests (`package.json`, `Cargo.toml`, `pyproject.toml`, `go.mod`) via `gh`, plus an on-demand **Search code across org** action using GitHub Code Search.

### 4. Automatic GitHub Issues & in-app triage

When `auto_issue` is enabled (the default), `slice-api` opens GitHub Issues automatically while your laptop is closed, with strict anti-spam guardrails:

- **High-precision trigger only:** 24/7 server auto-issues fire only for (a) deterministic OpenAPI / `git_spec` breaking or deprecation diffs that pass server-side deterministic code search, and (b) major semver SDK GitHub Releases when the repo's lockfile pins an older major version. Prose RSS and minor SDK entries queue as **Needs AI review** until quote-verified AI + code impact confirms `Affects us` in Slice.
- **Idempotent deduplication:** every issue body embeds a hidden HTML marker (`<!-- slice-api:id=<change-id> -->`, matching `slice-merge`'s check-run comment convention). `slice-api` never opens a second issue for the same change ID across restarts; if a sunset date or batch changes, it updates the existing open issue.
- **Batched per API poll:** multiple breaking changes detected in a single OpenAPI release are grouped into **one** issue per API update rather than one issue per field.
- **Two-way sync with GitHub Issues:** if a teammate closes the issue on GitHub (fixed or `not planned`), `slice-api` never reopens it and Slice moves the alert to **Resolved / Closed (#N)**. Conversely, clicking **Dismiss** in Slice on an alert with an open auto-filed issue offers `[x] Also close #N on GitHub with this note`.
- **Sunset reminders:** while an auto-filed deprecation issue remains open, `slice-api` posts one reminder comment at **30 days** and **7 days** before the sunset date and applies a `sunset-soon` label.
- **Pause & desktop enrichment:** pausing `slice-api` (for an API, a repo, or `--all`) stops issue filing immediately. When desktop AI impact mapping finds exact `file:line` call sites, Slice offers **Post affected lines to #N** to update the existing issue.

Every alert also appears in Slice's **Affects us** tab (with **All** and **Dismissed** tabs beside it, plus a collapsible **Not used here** section so nothing is silently hidden).

For an actionable alert, the detail pane shows:
- **Header:** API name, severity badge (icon + word: `Breaking`, `Deprecation`, `Behavior`, `Additive`), sunset countdown (if any), detection source (`OpenAPI diff`, `Changelog RSS`, `GitHub Release`), and a link to the auto-filed GitHub Issue (`#N`) if one exists.
- **What changed:** exact structural diff (before → after) or verbatim quoted excerpt with a link to the upstream changelog/release.
- **Affected code:** clickable `file:line` rows that open highlighted code inline (reusing AutoWiki's source preview).
- **Org blast radius** (when org-wide): table of affected repositories in the org, showing verdict or manifest match and a quick link to open that repo in Slice or on GitHub.
- **Actions** (at most one primary teal button per screen, per [DESIGN.md](DESIGN.md)):
  - **Open Issue #N** / **Post affected lines to #N** (when `slice-api` already filed the issue) or **Create GitHub Issue** (primary when running desktop-only or with `auto_issue: false`): previews title, body, and labels (`api-bot`) before posting.
  - **Copy migration brief** (Neutral): copies a structured Markdown brief (diff/quote + exact call sites + constraints) ready to paste into Claude Code, Codex, or another coding tool.
  - **Dismiss** (Ghost): marks the change dismissed for this `id` with an optional note (e.g. "We don't use this webhook event"); never alerts again for the same change hash.

---

## UI layout (following `DESIGN.md`)

API Bot lives at `Route::ApiBot` ([`src/views/api_bot.rs`](../src/views/api_bot.rs)) under **More tools → API Bot** (and optionally under **Collaboration** once a GitHub inbox and `.github/slice-apis.yml` are active, matching AutoWiki's placement).

- **Three-pane layout (from 960×600 up):**
  - **Middle list (320 px):**
    - Top segmented filter: **Alerts** | **APIs** | **Org** (Org tab shown when `<org>/.github` or org connection is active).
    - **Alerts** view: rows grouped by urgency (`Breaking`, `Deprecations`, `Needs check`, `Not used here` collapsed), each showing icon + status word, API name, short summary, sunset/age, and affected file count.
    - **APIs** view: registered APIs (marking inherited `Org` vs `Repo` vs `Local`), last check age, health badge, and **+ Add API** / **Scan repo** footer action.
    - **Org** view: org-wide APIs and active changes with affected-repo counts ("3 repos affected").
  - **Detail pane (flex):**
    - Top status strip (matching the merge queue's App line): `API Bot App: running on devbox, last poll 14 min ago` with **Check now**, **Pause**, and **History** (340 px right-hand log panel) — or `Desktop polling · Set up server App` when no server App is configured.
    - Alert detail, API config/snapshot inspector, or Org blast-radius matrix depending on the selected row.
- **Settings → Server Apps:** unified tab grouping all self-hosted Apps (`Merge App`, `API Bot`, …) by server host with one server-wide **Upgrade** button, per-App status/pause/removal, and API Bot server secrets (`auth_env`).

---

## What's stored

### On this device (`~/.config/slice/repos/<repo-id>/api-bot/`)

| File | Holds |
| --- | --- |
| `apis.yml` | Device-local registered APIs (before sharing to `.github/slice-apis.yml`) |
| `repo-apis-state.json` | Approved content hashes of `.github/slice-apis.yml` and `<org>/.github`'s file |
| `snapshots/<api-id>/` | Compressed canonical OpenAPI snapshots and RSS/Release watermarks (for desktop polling) |
| `changes.json` | Detected `ApiChange` items, AI prose extractions, verified quotes, and `file:line` impact verdicts |
| `triage.json` | Dismissed change IDs (with optional note), linked GitHub Issue numbers |
| `api-apps.json` | (In `~/.config/slice/`) Remembered `slice-api` server Apps, matching `merge-apps.json` |

### On the server (`slice-api`)

| What | Where |
| --- | --- |
| Binary (shared multi-call `slice-app api`) | `~/.local/share/slice/app/slice-app` |
| App config & key (`0700` / `0600`) | `~/.config/slice-api/apps/<app>/` (`config.json`, `app.pem`, optional `secrets.env`) |
| State, snapshots, cached default-branch trees, poll log, pause | `~/.local/state/slice-api/apps/<app>/` |
| Service | `~/.config/systemd/user/slice-api-<app>.service` or `~/Library/LaunchAgents/dev.slice.api.<app>.plist` |

---

## Tickets

IDs are stable. Don't renumber them.

### Phase 0: spike

**AB-01 · Sources & impact quality spike**
Replay ~15 real historical changes across 3–4 APIs (e.g. Stripe OpenAPI + changelog, GitHub REST + changelog, OpenAI SDK releases, and one small OpenAPI spec) against 1–2 real repositories.
- Done when: a table in this doc records OpenAPI diff precision (0 cosmetic false positives), quote-verified prose extraction recall (≥90% breaking/deprecation, 0 invented sunset dates), and usage-filtering precision ("Affects us" vs "Not used here").

### Phase 1: core registry, presets & deterministic differs (`slice-core`)

**AB-02 · Manifest types & parser**
Add `ApiRegistry`, `ApiEntry`, `ApiSource`, and YAML parsing for `.github/slice-apis.yml` (including same-repo `git_spec` and `auto_issue` flags).
- Done when: the example manifest round-trips, literal bearer/API-key strings in `auth_env` are rejected, and unknown keys, bad URLs, duplicate `id`s, or invalid intervals report exact line numbers.

**AB-03 · Built-in preset catalog**
Add the starter catalog (~15–25 popular APIs: Stripe, GitHub, OpenAI, Anthropic, Twilio, Resend, Cloudflare, Slack, Shopify, Linear, etc.) mapping preset slugs to official spec, RSS, and SDK release sources plus known package names for discovery.
- Done when: every preset parses cleanly and resolves overrides without mutating the base definition.
- Depends on AB-02.

**AB-04 · Org inheritance & merge resolver**
Resolve `<org>/.github`'s `.github/slice-apis.yml` combined with a repository's own `.github/slice-apis.yml` (`repos` glob filter, field overrides, `disabled: true`, trust hash checks).
- Done when: tests cover inheritance, pinning override, disabling an org API, and broken-file isolation.
- Depends on AB-02.

**AB-05 · Safe HTTP fetcher & `git_spec` loader**
Implement HTTPS-only (opt-in private host) fetching with `ETag` / `If-Modified-Since`, redirect/timeout/size caps (25 MiB), `auth_env` header injection, and cross-repo or same-repo Git spec loading via `gh`/Git.
- Done when: unchanged polls return `NotModified` with zero parsing, oversized responses fail cleanly, and credentials never appear in logs or errors.

**AB-06 · OpenAPI 3.x / Swagger 2.0 structural differ & circuit breaker**
Canonicalize OpenAPI/Swagger specs (resolving internal `$ref`s), strip cosmetic-only fields, emit deterministic `ApiChange` items for breaking changes, deprecations (`deprecated`, `x-sunset`), and additive changes, and flag >50% sudden endpoint drops as a held **Suspicious spec drop** warning.
- Done when: fixture tests cover every breaking/deprecation rule in [API_BOT_SOURCES.md](API_BOT_SOURCES.md), confirm cosmetic-only edits emit zero changes, and verify truncated specs trip the circuit breaker instead of emitting breaking changes.
- Depends on AB-01, AB-02.

**AB-07 · RSS/Atom & GitHub Releases parsers + deterministic SDK semver check**
Parse RSS 2.0, Atom, and GitHub Releases JSON into normalized feed entries deduplicated by ID + content hash; compare SDK releases against repo lockfile versions to flag major semver bumps deterministically; strip and fence prose HTML as untrusted data (queued for AI review, never auto-filing on raw keywords).
- Done when: fixture feeds deduplicate across polls, handle malformed XML gracefully, detect lockfile-matched major SDK bumps, and strip/fence HTML safely.
- Depends on AB-05.

### Phase 2: shared App runtime & self-hosted API Bot App (`crates/slice-app-kit`, `crates/slice-api`)

**AB-22 · Extract shared GitHub App runtime (`crates/slice-app-kit`)**
Extract app-agnostic GitHub App infrastructure from `crates/slice-merge` (`auth`, `install`, `service`, `setup`, `github`, `state`, `status`) into `crates/slice-app-kit`, and parameterize Slice's desktop SSH/manifest/Settings state machine (`src/github/merge_app.rs`, `src/remote/merge_app.rs`, `src/views/settings/merge_app.rs`) by `AppKind`.
- Done when: `crates/slice-merge` and all existing merge App tests pass unchanged on top of `crates/slice-app-kit`.

**AB-08 · `slice-api` crate, GitHub App auth & secrets**
New binary crate built on `crates/slice-app-kit` (`check`, `install`, `upgrade`, `uninstall`, `status`, `pause [--api <id> | <repo> | --all]`, `resume`, `log`, `apps`, `secret set <NAME>` over stdin to `secrets.env` mode `0600`), authenticating as a least-privilege GitHub App (`Contents: Read`, `Issues: Read & write`, `Metadata: Read`).
- Done when: `slice-api check` lists installations and warns on missing `<org>/.github`, unreachable `git_spec` repos, or missing `auth_env` secrets with no key material in logs.
- Depends on AB-02, AB-22.

**AB-09 · 24/7 poller, server code cache, org manifest sync & auto-issue filing**
Poll installed repositories (skipping archived ones) and `<org>/.github` on `poll_interval_hours`; maintain lightweight cached default-branch trees per installed repo (refreshed only on default-branch SHA change); enforce Day-0 baseline (no historical flood on first poll); run deterministic OpenAPI/`git_spec` diffs (with >50% circuit breaker) and RSS/Release fetch + dedupe; auto-file or update batched GitHub Issues **only** for usage-matched OpenAPI diffs and lockfile-matched major SDK releases (idempotent via `<!-- slice-api:id=... -->`, respecting closures and `auto_issue: false`); post 30-day and 7-day sunset reminder comments (`sunset-soon` label); obey per-API, repo, and `--all` pauses.
- Done when: fixture tests verify `304 Not Modified`, Day-0 baseline, server code-cache usage gating, prose RSS held for AI review, circuit breaker, idempotent auto-issues, sunset reminders, never reopening closed issues, and per-API pause.
- Depends on AB-04, AB-06, AB-07, AB-08.

**AB-10 · Setup, secrets, status, pause & upgrade from Slice (SSH)**
Add **Settings → Server Apps** reusing `AppKind` plumbing (pre-filling existing server host from `slice-merge`), plus **Set secret on `<server>`** (`auth_env`) over SSH stdin, partial App install warnings, per-API/repo/global pause, log viewer, upgrade, and remove.
- Done when: fresh setup on a test host starts `slice-api` without its private key ever reaching Slice, secrets write as `0600` over stdin, and Slice reads status, warnings, and detected changes over SSH.
- Depends on AB-09, AB-22.

### Phase 3: desktop discovery, AI analysis & org blast radius

**AB-11 · Auto-discovery scanner**
Scan a clean copy of the default branch (on the repo's host) for known SDKs in lockfiles/manifests and `.env.example`, plus an optional read-only AI pass for raw base URLs and version headers.
- Done when: scanning sample TypeScript, Rust, and Python repos proposes the expected presets and skips dev-only unrelated packages.
- Depends on AB-03.

**AB-12 · Quote-verified AI prose extraction**
Run read-only AI extraction on new RSS/Atom entries and GitHub Release bodies (fenced as untrusted data) using the user's Claude Code or Codex sign-in, then deterministically verify every verbatim quote in `slice-core` before saving.
- Done when: tests cover verified quotes, retried/dropped unverified quotes, prompt-injection payloads in feed text, and lockfile-version filtering for SDK releases.
- Depends on AB-01, AB-07.

**AB-13 · Hybrid code-usage impact mapper**
Run deterministic symbol/path/webhook search on a clean copy of the default branch first, then a read-only AI impact job on candidate matches to produce verdicts (`Affects us — breaking`, `Affects us — deprecation`, `Relevant`, `Not used here`) with verified `file:line` citations.
- Done when: unused endpoints collapse to `Not used here` with zero AI calls, and impacted files cite real line ranges at the default-branch commit.
- Depends on AB-01, AB-06, AB-12.

**AB-14 · Org-wide blast radius engine**
Combine exact AI-verified `file:line` verdicts (for repos open in Slice) with server-side deterministic code-cache hits across all installed org repos (`slice-api`), or manifest/`.github/slice-apis.yml` matches + on-demand GitHub Code Search when running desktop-only.
- Done when: one breaking change lists every affected repository in a multi-repo fixture org without cloning them locally.
- Depends on AB-04, AB-09, AB-13.

### Phase 4: API Bot UI (`src/views/api_bot.rs`) & triage

**AB-15 · Persistence, Day-0 baseline, two-way Issue sync & desktop fallback poller**
Save local `apis.yml`, snapshots, changes, impact verdicts, and triage state per repository under Slice's config folder; enforce Day-0 baseline on first registration; sync closed GitHub Issues back into Slice as **Resolved / Closed (#N)**; run desktop catch-up polling when no `slice-api` server App is configured.
- Done when: triage dismissals, linked issue states, and snapshots survive restart without mixing repositories.
- Depends on AB-06, AB-07, AB-13.

**AB-16 · Three-pane API Bot view (Alerts, APIs, Org)**
Replace the placeholder in [`src/views/api_bot.rs`](../src/views/api_bot.rs) with the Alerts inbox (`Affects us` / `All` / `Dismissed` + collapsed `Not used here`), APIs list (with per-API pause and suspicious spec-drop confirmation), Org blast-radius view, inline `file:line` preview, and server App status strip (including missing secret / partial install warnings) + History log panel.
- Done when: scenes render cleanly from 960×600 across all three layouts (Sidebar, Icon rail, Top tabs) with at most one primary button per screen.
- Depends on AB-10, AB-14, AB-15.

**AB-17 · Discovery wizard & manifest editor (Share with repository)**
Add the **Scan repository** onboarding checklist, **Add / Edit API** form (preset picker + direct URLs + cross/same-repo `git_spec`), and **Share with repository** diff/commit/PR dialog (handling protected branches, concurrent-edit Reload, and *"Sharing in pull request #N"* pending state keeping local `apis.yml` active until merge).
- Done when: saving `.github/slice-apis.yml` works against fixture `gh`, pending share PR state locks local edits cleanly, and conflict reload preserves edits.
- Depends on AB-11, AB-16.

**AB-18 · Manual snapshot drop (local & remote repos)**
Let users drop a local OpenAPI file or Markdown/text/PDF release note onto a registered API to diff against the previous snapshot and run usage-impact mapping on the repository's host (obeying [REMOTE.md](REMOTE.md) so remote repo source files never leave the host).
- Done when: dropping two consecutive OpenAPI files produces the expected diff and impact verdicts offline and on a fixture remote repo.
- Depends on AB-06, AB-12, AB-16.

**AB-19 · Issue enrichment, two-way Dismiss-to-close, desktop Create Issue & migration brief**
Link alerts to issues auto-filed by `slice-api`, let users post verified `file:line` call sites onto an existing issue (**Post affected lines to #N**), offer `[x] Also close #N on GitHub` when dismissing an alert with an open issue, support one-click **Create GitHub Issue** (when running desktop-only or with `auto_issue: false`), and copy a structured migration brief for coding tools.
- Done when: tested against fixture `gh`, preventing duplicate issue creation and syncing closures cleanly in both directions.
- Depends on AB-16.

### Phase 5: verification & docs

**AB-20 · Live run**
Run `slice-api` and desktop API Bot for two weeks on Slice and at least one multi-repo org with 3+ real external APIs.
- Done when: the checklist records alert precision, dismissed noise rate, verified quotes, and zero leaked secrets.

**AB-21 · User docs, design rules & checklist**
Document `slice-api` setup and `.github/slice-apis.yml`, update [DESIGN.md](DESIGN.md) for `Route::ApiBot`, and link section 4 of [IMPLEMENTATION_CHECKLIST.md](IMPLEMENTATION_CHECKLIST.md) to this spec.

---

## v2 & Later

Each item starts when its trigger arrives, not on a date.

| Phase | Item | Trigger / Notes |
| --- | --- | --- |
| **v2** | **Automated migration PRs & Auto-merge handoff (Option A)** | Once AB-20 confirms high impact-mapping precision. One-click handoff to Claude Code / Codex (in a clean worktree on the repo host) opens a PR on `api-bot/<api>` with the `api-bot` label; Slice offers a `.github/slice-merge.yml` rule template (e.g. `head_branch: "api-bot/*"`, `doors: two_way_only`, required checks passed) so low-risk migrations auto-merge cleanly via `slice-merge`. |
| **v2** | **GraphQL schema diffing** | First team depending heavily on GraphQL APIs (Shopify, Linear, GitHub GraphQL). Deterministic SDL/introspection differ emitting `ApiChange`. |
| **v2** | **HTML docs page watching** | Vendors without OpenAPI, RSS, or GitHub Releases. Readability extraction + optional CSS selector + clear failure diagnostics when blocked. |
| **v2** | **Protobuf / gRPC & AsyncAPI differs** | Teams with internal gRPC or event-driven webhook/Kafka schemas. |
| **v2** | **Persistent per-repo API usage index** | Maintained incrementally on merges (reusing AutoWiki's merge loop) so new API alerts map without full-repo scans. |
| **v2** | **Guided review / AI review warnings** | Warn PR authors when a new diff introduces a call to a deprecated external endpoint or adds an unregistered external API. |
| **v2** | **Runtime `Deprecation` / `Sunset` header capture** | Opt-in local dev / CI header inspection (RFC 8594). |
| **Later** | **Server-side AI jobs (API-key mode)** | Once Slice supports API-key server jobs (checklist 5.4), `slice-api` can run quote-verified prose extraction and code impact checks overnight too. |
| **Later** | **Shared team triage state** | Sync dismissed alerts and snoozed sunsets across teammates via GitHub Issues or a dedicated state branch. |
| **Later** | **Open community API catalog** | Move built-in presets to a PR-maintained open catalog repo anyone can contribute to. |
| **Later** | **Producer-side breaking-change checks** | In a repo that *exposes* an API spec, warn PR authors when a change breaks downstream registered consumer repos. |
