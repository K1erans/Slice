# API Bot: Implementation Plan

Execution plan for [API_BOT.md](API_BOT.md) (`AB-01` through `AB-22`). One ticket = one small, testable pull request.

---

## 1. Architecture & crate map

API Bot follows Slice's existing split: pure logic in `slice-core`, shared GitHub App server plumbing in `slice-app-kit`, lightweight sync server binary in `slice-api`, and Rune desktop UI + AI orchestration in `slice`.

```text
Cargo.toml (workspace)
├── crates/slice-core/src/
│   ├── api_bot/                 # AB-02..AB-07, AB-13 (pure Rust, no UI)
│   │   ├── manifest.rs          # .github/slice-apis.yml parser (serde-saphyr, line errors)
│   │   ├── presets.rs           # Built-in catalog (Stripe, GitHub, OpenAI, etc.)
│   │   ├── inherit.rs           # <org>/.github + repo override resolver
│   │   ├── change.rs            # Shared ApiChange, ImpactVerdict, Evidence types
│   │   ├── openapi.rs           # OpenAPI 3.x / Swagger 2.0 canonicalizer, differ, >50% circuit breaker
│   │   ├── feeds.rs             # RSS/Atom + GitHub Releases parser, dedupe, lockfile semver check
│   │   ├── search.rs            # Deterministic path/symbol/webhook code search
│   │   └── quotes.rs            # Verbatim quote verifier & untrusted-text fencer
│   ├── protocol.rs              # Extend remote host protocol for API Bot scan/impact jobs
│   └── worktree.rs              # Reused as-is for clean default-branch copies
│
├── crates/slice-app-kit/        # AB-22: extracted from crates/slice-merge
│   └── src/                     # auth, install, service, setup, github, state, status
│
├── crates/slice-merge/          # AB-22: thin merge-domain binary on slice-app-kit
│
├── crates/slice-api/            # AB-08..AB-09: thin API-polling binary on slice-app-kit + slice-core
│   └── src/
│       ├── fetch.rs             # Safe HTTPS fetcher (ureq 3 + rustls, ETag, 25 MiB cap, auth_env)
│       ├── cache.rs             # Cached default-branch trees per installed repo (SHA-keyed)
│       ├── secrets.rs           # secrets.env (mode 0600) + `secret set` over stdin
│       ├── issues.rs            # Batched idempotent auto-issues + 30d/7d sunset reminders
│       └── poll.rs              # 24/7 poll loop, Day-0 baseline, per-API/repo/--all pause
│
└── src/
    ├── github/app_setup.rs      # AB-22: generalized from src/github/merge_app.rs (AppKind)
    ├── remote/app_ssh.rs        # AB-22: generalized from src/remote/merge_app.rs (AppKind)
    ├── views/settings/app.rs    # AB-22 + AB-10: shared Settings UI for Merge App & API Bot App
    ├── api_bot/                 # AB-11..AB-15, AB-18..AB-19 (desktop model, store, AI jobs)
    │   ├── discover.rs          # Lockfile/.env + optional read-only AI discovery
    │   ├── extract.rs           # Read-only AI prose extraction + slice-core quote check
    │   ├── impact.rs            # Hybrid deterministic + read-only AI file:line impact mapper
    │   ├── blast_radius.rs      # Org-wide blast radius (server cache + desktop fallback)
    │   ├── store.rs             # Per-repo persistence, Day-0 baseline, two-way issue sync
    │   └── issues.rs            # Post affected lines to #N, Dismiss-to-close, Create Issue, brief
    └── views/api_bot/           # AB-16..AB-19 (replaces placeholder src/views/api_bot.rs)
        ├── mod.rs               # Three-pane shell (Alerts | APIs | Org) + App status strip
        ├── alerts.rs            # Alert list + detail + inline file:line preview
        ├── apis.rs              # Registered APIs list, per-API pause, spec-drop confirm, dropzone
        ├── org.rs               # Org-wide blast radius table
        └── editor.rs            # Scan wizard, Add/Edit API form, Share with repo PR dialog
```

### Dependencies to add (minimal, matching Slice's sync stack)
- `quick-xml` (or `roxmltree`) in `slice-core` for RSS 2.0 / Atom parsing (no heavy XML/DOM crates).
- `slice-api` reuses the exact HTTP/TLS stack already in `slice-merge` (`ureq 3` + `rustls` + `ring`) and `slice-core` reuses `serde-saphyr`, `serde_json`, `blake3`, and `pulldown-cmark`.
- Add an `embedded-api-app` Cargo feature in root `Cargo.toml` mirroring `embedded-merge-app` for Mac release builds.

---

## 2. Dependency flow & parallel tracks

```mermaid
flowchart TD
    M0["Milestone 0: AB-01 Quality Spike (Go/No-Go Gate)"]
    AB02["AB-02 Manifest Parser"]
    AB22["AB-22 Extract slice-app-kit"]

    M0 --> AB02
    M0 --> AB22

    subgraph Core["Milestone 1: Core Engine (slice-core)"]
        AB03["AB-03 Presets"]
        AB04["AB-04 Org Inheritance"]
        AB05["AB-05 Fetcher & git_spec"]
        AB06["AB-06 OpenAPI Differ"]
        AB07["AB-07 RSS & Releases"]
    end

    AB02 --> AB03
    AB02 --> AB04
    AB02 --> AB05
    AB02 --> AB06
    AB05 --> AB07

    subgraph Server["Milestone 2: 24/7 Server App (slice-api)"]
        AB08["AB-08 slice-api Auth & Secrets"]
        AB09["AB-09 Poller, Tree Cache & Auto-Issues"]
        AB10["AB-10 Settings SSH Setup & Controls"]
    end

    AB22 --> AB08
    AB02 --> AB08
    AB04 --> AB09
    AB06 --> AB09
    AB07 --> AB09
    AB08 --> AB09
    AB09 --> AB10
    AB22 --> AB10

    subgraph Desktop["Milestone 3: Desktop AI & Blast Radius"]
        AB11["AB-11 Discovery Scanner"]
        AB12["AB-12 AI Prose Extraction"]
        AB13["AB-13 Hybrid Impact Mapper"]
        AB14["AB-14 Org Blast Radius"]
    end

    AB03 --> AB11
    AB07 --> AB12
    AB06 --> AB13
    AB12 --> AB13
    AB04 --> AB14
    AB09 --> AB14
    AB13 --> AB14

    subgraph UI["Milestone 4: API Bot UI & Triage"]
        AB15["AB-15 Store & Two-way Sync"]
        AB16["AB-16 Three-pane View"]
        AB17["AB-17 Wizard & Share PR"]
        AB18["AB-18 Manual Snapshot Drop"]
        AB19["AB-19 Issue Actions & Brief"]
    end

    AB13 --> AB15
    AB10 --> AB16
    AB14 --> AB16
    AB15 --> AB16
    AB11 --> AB17
    AB16 --> AB17
    AB16 --> AB18
    AB16 --> AB19

    subgraph Verify["Milestone 5: Live Run & Docs"]
        AB20["AB-20 Two-week Live Run"]
        AB21["AB-21 User Docs & DESIGN.md"]
    end

    AB17 --> AB20
    AB18 --> AB20
    AB19 --> AB20
    AB20 --> AB21
```

---

## 3. Milestone-by-milestone execution plan

### Milestone 0 — Prove quality before writing product code (Gate)

| PR | Scope | Verification / Exit gate |
| --- | --- | --- |
| **Spec PR** | Mark [API_BOT.md](API_BOT.md) accepted; link section 4 of [IMPLEMENTATION_CHECKLIST.md](IMPLEMENTATION_CHECKLIST.md). | Clean docs diff reviewed by user. |
| **AB-01** | **Quality spike** (scripts + fixtures in scratch/test data; results recorded in [API_BOT.md](API_BOT.md)). Replay ~15 real historical changes across Stripe (OpenAPI + changelog), GitHub REST, OpenAI SDK releases, and 1 small OpenAPI spec against 1–2 real repos. | **Go gate:** 0 cosmetic OpenAPI false positives; ≥90% breaking/deprecation recall on prose with 0 invented sunset dates; accurate `Affects us` vs `Not used here` filtering. |

> Do not start Milestone 1 until `AB-01` passes and locks the prompt/diff rules (same discipline as `WK-02` and `AM-01`).

---

### Milestone 1 — Core registry, presets & deterministic differs (`slice-core`)

Can run **in parallel** with `AB-22` right after `AB-01`.

| PR | Key modules | Acceptance check |
| --- | --- | --- |
| **AB-02** | `crates/slice-core/src/api_bot/{manifest.rs, change.rs}` | Round-trip YAML tests; rejects literal bearer/API keys in `auth_env`; exact line numbers on unknown keys, bad URLs, duplicate `id`s, out-of-range intervals. |
| **AB-03** | `crates/slice-core/src/api_bot/presets.rs` | Starter catalog (~15–25 APIs) parses cleanly; preset + user overrides merge without mutating base definitions. |
| **AB-04** | `crates/slice-core/src/api_bot/inherit.rs` | `<org>/.github` inheritance, `repos` glob filter, per-repo `pin`/`scope`/`notify`/`disabled` overrides, trust hash checks, broken-file isolation. |
| **AB-05** | `crates/slice-core/src/api_bot/fetch.rs` (or transport trait + impl) | Conditional `ETag`/`If-Modified-Since` (`304 Not Modified`), HTTPS-only default, 25 MiB cap, `auth_env` injection (redacted from logs), cross-repo & same-repo `git_spec` loader. |
| **AB-06** | `crates/slice-core/src/api_bot/openapi.rs` | Internal `$ref` resolution, cosmetic diff stripping, all breaking/deprecation rules from [API_BOT_SOURCES.md](API_BOT_SOURCES.md), >50% sudden endpoint-drop circuit breaker; benchmarked on a Stripe-sized (~15 MiB) spec. |
| **AB-07** | `crates/slice-core/src/api_bot/{feeds.rs, quotes.rs}` | RSS 2.0, Atom, GitHub Releases parsing + ID/hash dedupe, lockfile semver major-bump check, HTML stripping & untrusted-data fencing. |

**Milestone check:** `cargo test -p slice-core` passes with full fixture coverage; zero AI or network calls in tests.

---

### Milestone 2 — Shared App runtime & 24/7 server App (`slice-app-kit`, `slice-api`)

| PR | Key modules | Acceptance check |
| --- | --- | --- |
| **AB-22** | New `crates/slice-app-kit`, refactor `crates/slice-merge`, generalize `src/github/merge_app.rs`, `src/remote/merge_app.rs`, `src/views/settings/merge_app.rs` by `AppKind`. | **Zero regressions:** every existing `slice-merge` and desktop merge-app test passes unchanged (`cargo test -p slice-merge && cargo test merge_app`). |
| **AB-08** | New `crates/slice-api` on `slice-app-kit`; CLI (`check`, `install`, `upgrade`, `uninstall`, `status`, `pause`, `resume`, `log`, `apps`, `secret set <NAME>`). | `slice-api check` lists installations and flags missing `<org>/.github`, unreachable `git_spec` repos, or missing `auth_env` secrets; `secrets.env` enforced mode `0600`; zero key/secret material in logs. |
| **AB-09** | `crates/slice-api/src/{poll.rs, cache.rs, issues.rs}` + `slice-core/src/api_bot/search.rs` | Fixture GitHub server tests verify: SHA-keyed default-branch tree cache, Day-0 baseline (no historical flood), server-side deterministic usage gating, >50% circuit breaker, prose RSS held for AI review, batched idempotent auto-issues (`<!-- slice-api:id=... -->`), 30d/7d sunset reminders, never reopening closed issues, and `--api` / repo / `--all` pause. |
| **AB-10** | **Settings → API Bot App** (reusing `AppKind` UI), **Set secret on `<server>`** over SSH stdin, pre-filled server host, partial install warnings, status/pause/log/upgrade. | Headless scenes for Settings → API Bot App render cleanly; fixture SSH tests verify private key never reaches Slice and secrets pipe via stdin only. |

**Milestone check:** `cargo test -p slice-app-kit -p slice-merge -p slice-api` + headless Settings scene checks at `960×600`.

---

### Milestone 3 — Desktop discovery, AI analysis & org blast radius

Can start `AB-11`, `AB-12`, `AB-13` as soon as Milestone 1 lands (in parallel with Milestone 2).

| PR | Key modules | Acceptance check |
| --- | --- | --- |
| **AB-11** | `src/api_bot/discover.rs` | Deterministic lockfile/manifest/`.env.example` scan + optional read-only AI URL/header scan on clean default-branch worktree (local & remote host via `protocol.rs`). Tested on fixture TS, Rust, and Python repos. |
| **AB-12** | `src/api_bot/extract.rs` | Fenced read-only AI prose extraction (Claude Code / Codex) + deterministic `slice-core` verbatim quote check (retry once, then drop unverified); prompt-injection fixture test. |
| **AB-13** | `src/api_bot/impact.rs` | Hybrid deterministic search → read-only AI verdict (`Affects us — breaking`, `Affects us — deprecation`, `Relevant`, `Not used here`) with `slice-core`-verified `file:line` citations at the default-branch commit. Unused OpenAPI paths spend 0 AI calls. |
| **AB-14** | `src/api_bot/blast_radius.rs` | Combines AI-verified `file:line` verdicts (open repos) + `slice-api` server tree-cache hits across all installed org repos + desktop-only fallback (manifests via `gh` + on-demand GitHub Code Search). |

**Milestone check:** All AI jobs tested with Slice's stand-in coding tool harness (`crates/slice-core/src/fixture.rs`) on both local and remote fixtures.

---

### Milestone 4 — API Bot UI (`src/views/api_bot.rs`) & triage workflow

Follows [DESIGN.md](DESIGN.md): `rune-kit` components first, theme tokens only, responsive from `960×600` across Sidebar / Icon rail / Top tabs, at most one primary teal button per screen.

| PR | Key modules | Acceptance check |
| --- | --- | --- |
| **AB-15** | `src/api_bot/store.rs` | Per-repo persistence (`apis.yml`, snapshots, changes, triage), Day-0 baseline, two-way GitHub Issue closure sync (**Resolved / Closed (#N)**), desktop fallback poller. Survives restart without mixing repos. |
| **AB-16** | `src/views/api_bot/{mod.rs, alerts.rs, apis.rs, org.rs}` | Replaces placeholder `src/views/api_bot.rs`. Three-pane view (**Alerts** \| **APIs** \| **Org**), collapsed **Not used here**, inline `file:line` preview, per-API pause, suspicious spec-drop confirmation, server App status strip + 340 px History log panel. Headless `--tree` checks at `960×600` in all 3 layouts. |
| **AB-17** | `src/views/api_bot/editor.rs` | **Scan repository** wizard, **Add / Edit API** form (preset picker, direct URLs, cross/same-repo `git_spec`), **Share with repository** diff/commit/PR dialog with conflict Reload and *"Sharing in pull request #N"* pending state. |
| **AB-18** | `src/api_bot/manual.rs` + dropzone in `views/api_bot/apis.rs` | Drop local OpenAPI or Markdown/text/PDF release notes; diffs offline and runs impact scan on the repo host (obeying [REMOTE.md](REMOTE.md)). |
| **AB-19** | `src/api_bot/issues.rs` + detail actions | **Post affected lines to #N**, **Dismiss** with `[x] Also close #N on GitHub`, desktop one-click **Create GitHub Issue**, and **Copy migration brief**. Fixture `gh` tests verify zero duplicates and two-way closure sync. |

**Milestone check:** Full `cargo test` suite + headless Rune scene verification (`api-bot-*` scenes) at `960×600` and `1440×900` across all 3 navigation layouts.

---

### Milestone 5 — Live run & documentation

| PR | Scope | Acceptance check |
| --- | --- | --- |
| **AB-20** | **Two-week live run** on Slice + at least one multi-repo org with 3+ real APIs (`slice-api` on a real server + desktop Slice). | Record alert precision, dismissed noise rate, quote verification accuracy, and zero leaked secrets in [API_BOT.md](API_BOT.md). |
| **AB-21** | Write user setup doc (`docs/API_BOT_APP.md` or section in `API_BOT.md`), update [DESIGN.md](DESIGN.md) for `Route::ApiBot`, update [IMPLEMENTATION_CHECKLIST.md](IMPLEMENTATION_CHECKLIST.md), wire `embedded-api-app` into Mac release workflow. | Docs match shipped UI and CLI flags. |

---

## 4. Top risks & where each is retired

| Risk | Retired in | Mitigation |
| --- | --- | --- |
| AI hallucinates breaking changes or sunset dates from noisy changelogs | **AB-01**, **AB-12** | Mandatory verbatim quotes verified by `slice-core`; prose never auto-files issues before desktop verification. |
| Auto-issues spam repos with false positives or CDN glitches | **AB-06**, **AB-09** | Server-side cached default-branch code search, Day-0 baseline, >50% spec-drop circuit breaker, batched idempotent issues, per-API pause. |
| Extracting `slice-app-kit` regresses production `slice-merge` | **AB-22** | Pure refactor PR with zero behavior changes, gated on the entire existing `slice-merge` + desktop merge-app test suite passing unchanged. |
| Giant OpenAPI specs (e.g. Stripe ~15 MiB) make polling slow or memory-heavy | **AB-05**, **AB-06** | Conditional `ETag` (`304 Not Modified` skips parse), 25 MiB cap, compressed canonical snapshots, benchmarked in `AB-06`. |
| Remote SSH repo code leaks to laptop during manual snapshot drop | **AB-11**, **AB-18** | Reuse `slice-core::worktree` + `protocol.rs` so all repo reads and AI jobs stay strictly on the repo host. |

---

## 5. Recommended next steps

1. **Accept the spec:** flip [API_BOT.md](API_BOT.md) from `draft` to `accepted` and link [IMPLEMENTATION_CHECKLIST.md](IMPLEMENTATION_CHECKLIST.md) section 4 to it.
2. **Run `AB-01` (Quality spike):** validate real OpenAPI diffs, prose quote extraction, and code-usage filtering on ~15 historical API changes before building the engine.
3. **Kick off `AB-02` and `AB-22` in parallel** as soon as `AB-01` passes: one track builds `slice-core::api_bot`, the other extracts `crates/slice-app-kit` cleanly underneath `slice-merge`.
