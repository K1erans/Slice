# Auto-merge spec

Auto-merge lets a repository merge pull requests that meet its rules. Some rules merge on their own, and others wait for someone to click **Merge** in Slice. A small GitHub App on your own server enforces shared rules while Slice is closed. Slice is where you edit rules, watch the queue, run AI jobs and pause the App.

This spec replaces section 3 of the [implementation checklist](IMPLEMENTATION_CHECKLIST.md). Each ticket below should be one small pull request.

## Decisions

| # | Decision |
| --- | --- |
| 1 | Auto-merge is part of Automations: one engine, one rule format, one editor. Merging is an action. The queue is a read-only view of every PR against the merge rules. |
| 2 | Each merge rule has a mode: **Ask me** (a Merge button in the queue) or **Merge automatically**. When a PR matches several rules, the verdict closest to merging counts: Ready, then Waiting, then Blocked. Between two Ready rules, the automatic one wins; any other tie goes to the rule listed first. |
| 3 | Every merge rule gets a fixed floor that can't be removed. Approvals are set per rule and can be zero. |
| 4 | A self-hosted GitHub App merges while Slice is closed, under its own bot identity. |
| 5 | The App runs on a server you already manage. There's no serverless option for now. |
| 6 | Agent jobs (guides, AI review, Custom review) run only in Slice on your device, with your own sign-in. |
| 7 | Shared rules live in `.github/slice-merge.yml` and are read **only from the default branch**. Slice changes them with a commit or a PR. |
| 8 | Automatic rules count only approvals of the exact head commit. **Ask me** rules follow GitHub's branch protection. |
| 9 | GitHub handles PRs that are behind their base. The App updates the branch itself only for an automatic rule that needs zero approvals, and only when being behind is the one thing it waits for. |
| 10 | Slice can pause the App for one repository or for everything, over SSH, and the App obeys at once. |
| 11 | The App polls GitHub. Optional webhooks wake the poller early. |
| 12 | Shared rules are the minimum. Personal rules on your device add AI jobs and can only make merging stricter. |
| 13 | Slice sets up the App end to end: GitHub's manifest flow, then deploying to the server over SSH. A `slice-merge setup` command does the same from a terminal. |
| 14 | Jev checks plain-language criteria. The App scores shared rules on its server with its own Typesafe key. Slice scores your personal rules on your device with the key you connected for guided review. Every caller asks the same model, `jev-1.16.0`. Since the Jev spike (AM-01) passed, Jev conditions work in automatic rules as well as **Ask me** rules. |
| 15 | A Slice status counts only if a trusted person posted it. A rules file that can't be read means no merges. Every PR gets a `Slice merge` check run with the reasons. |
| 16 | Merge rules state only what a merge needs, and they read the results reviewers report. How a reviewer looks at code lives in `.github/slice-review.yml` on the default branch: the sensitive paths, the files Jev skips, and how each bot's score is read. When that file exists, it wins in the queue, the App, Automations and AI review. |
| 17 | After each automatic merge, the App posts one comment on the PR with the rule, the merge method, the head and every condition the rule met. |

## User stories

The **maintainer** sets up the App and owns the shared rules. A **reviewer** approves and merges PRs in Slice. An **author** opens PRs, often without Slice. A **teammate** sees results only on GitHub.

| # | Story | Tickets |
| --- | --- | --- |
| US-1 | As a maintainer, I want docs-only PRs to merge on their own once checks pass, so typo fixes don't wait for me. | AM-06, AM-25 |
| US-2 | As a maintainer, I want Dependabot's lock-file bumps to merge on their own, and their branch updated when they fall behind, so dependencies stay current without my attention. | AM-06, AM-25, AM-26 |
| US-3 | As a reviewer, I want one queue of every open PR saying Ready, Waiting or Blocked and why, so I know what needs me without opening each PR. | AM-04, AM-15 |
| US-4 | As a reviewer, I want to merge a Ready PR with one click, knowing a last-second push can't sneak in unchecked code. | AM-20 |
| US-5 | As a maintainer, I want safety rules I can't accidentally delete, such as no drafts, no failing checks and no outstanding change requests, so a careless edit can't make a rule dangerous. | AM-05, AM-16 |
| US-6 | As a maintainer, I want rule changes reviewed and recorded like code, and I don't want a PR to be able to loosen the rules that judge it. | AM-14, AM-18 |
| US-7 | As a maintainer, I want merges to keep happening while my laptop is closed. | AM-21 to AM-25, AM-32 |
| US-8 | As a maintainer, I want an approval to stop counting for automatic merges once new commits land, so nobody's approval covers code they didn't see. | AM-08 |
| US-9 | As a maintainer, I want to write a criterion in plain language, such as "makes network calls", and have it checked against the code, with the offending code shown when it fails. | AM-01, AM-12, AM-29 |
| US-10 | As a maintainer, I want to require a minimum score from a review bot such as Greptile or CodeRabbit, counting only a score for the current commit. | AM-11 |
| US-11 | As a maintainer, I want one-way-door changes kept out of automatic merges, using Slice's door assessment, without anyone being able to fake that assessment. | AM-10, AM-19 |
| US-12 | As a reviewer, I want my own extra rules on my machine, such as "run AI review first" or "only if I've reviewed every file", without loosening the team's rules. | AM-13, AM-16 |
| US-13 | As an author or teammate without Slice, I want to see on GitHub why my PR isn't merging and what would unblock it. | AM-23, AM-24 |
| US-14 | As a maintainer, I want to stop all merging instantly when something looks wrong, and see who paused it and when. | AM-27, AM-34 |
| US-15 | As a maintainer, I want to see every decision and merge the App made, so I can explain afterwards why something merged. | AM-28, AM-35 |
| US-16 | As a maintainer, I want to set up the App from Slice in a few clicks, without hand-copying keys or editing server config. | AM-31 to AM-33, AM-36 |
| US-17 | As a maintainer whose server can't take inbound traffic, I want the App to work with polling alone, and to turn on webhooks for faster merges if I have a public endpoint. | AM-22, AM-30 |
| US-18 | As a maintainer, I want a broken rules file to stop merges rather than merge everything, and to see the error on every PR. | AM-24 |

## Terms

- **Shared rule:** a rule in `.github/slice-merge.yml`. The App and Slice both enforce it.
- **Personal rule:** a rule saved on your device, as Automations rules are today.
- **Floor:** the conditions every merge rule gets automatically.
- **Verdict:** **Ready**, **Waiting** or **Blocked**, with a reason for each unmet condition. **Waiting** means the condition can still come true without anyone acting, for example pending checks, a status not yet posted, or a Jev check still running. **Blocked** means someone has to act.
- **Head:** the PR's current head commit. Every verdict, approval, status and score is tied to the head.
- **Review settings:** `.github/slice-review.yml`, read from the default branch. It says how reviewers look at code. Merge rules never hold these settings.

## Rules file

```yaml
version: 1
# Who may post Slice statuses (Slice / door) that rules rely on. Maintainers always count.
trusted: [kk]
rules:
  - name: Docs
    mode: automatic          # automatic | ask
    merge_method: squash     # squash | merge | rebase, limited to what the repository allows
    approvals: 0
    when:
      only_touches: ["docs/**", "**/*.md"]
  - name: Small refactors
    mode: ask
    approvals: 1
    when:
      only_touches: ["src/**"]
      never_touches: ["src/auth/**", "migrations/**"]
      lines_under: 250
      checks_passed: ["ci / test"]
      doors: two_way_only
      bot_score: { from: "greptile-apps[bot]", at_least: 4 }
      jev:
        - { statement: "makes network calls", at_most: 0.3 }
```

The Jev statement is written the positive way, "makes network calls", with `at_most`, instead of "makes no network calls" with `at_least`. TypeSafe's guidance for Jev says to ask the positive form and treat a low score as a pass, because Jev reads negative wording less reliably. A statement takes exactly one of `at_least` or `at_most`. Start at 0.7 for a statement that should be true and at 0.3 for one that should be false, as TypeSafe suggests.

How reviewers look at code lives in `.github/slice-review.yml`, next to it. The two files parse on their own, so an error in one never makes the other unreadable:

```yaml
risk:
  sensitive: ["**/auth/**", "migrations/**"]
jev:
  skip: ["vendor/**"]
bots:
  "greptile-apps[bot]": { find: "Confidence score: {n}/5" }
```

## Review settings file

Every section of `.github/slice-review.yml` is optional.

| Key | Meaning | When it's left out |
| --- | --- | --- |
| `risk.sensitive` | Globs that make a change Full risk. They ignore case, apply to every changed file, lock files included, and match a renamed file's old path as well as its new one. `[]` means nothing is sensitive. | The built-in list: `**/auth/**`, `**/crypto/**`, `**/security/**` and `**/*secret*`. |
| `jev.skip` | Globs of files Jev leaves out of its chunks. | Jev skips nothing beyond lock files. |
| `bots.<login>.find` | The template for that bot's score: exactly one `{n}`, at least two other characters with a letter or digit among them, no `-` right before `{n}`, and the `{n}` in text GitHub shows (not in code, a quote, a comment, struck-through text, image alt text, a link title or a link definition). It follows AM-11's matching rules. | No bot has a template. |

What wins where:

- When the file exists on the default branch, its settings apply everywhere: the queue, the App, Automations and the specialists of AI review.
- When the file is missing, shared rules use the built-in settings, in the App and in Slice alike. Your personal rules, Automations and AI review use the sensitive paths saved on this device for that repository, with no Jev skips and no bot templates.
- An empty file, a file of comments only, and a file that holds only `---` or `~` read as the built-in settings.
- When the file is broken, every shared verdict is Blocked with the error and its line, as with a broken rules file, and the App merges nothing. The `Slice merge` check run names `.github/slice-review.yml`. Automations and AI review then use the built-in defaults, as the queue does for personal rules, so a pull request never gets two risk tiers. The device's sensitive paths are the fallback only when the file is absent, and then only for personal rules, Automations and AI review.
- Slice and the App treat a file they can't read the same way as a broken one: a folder, a symlink, a file over 1 MiB or a file that isn't UTF-8. The error names the file. Slice still reads every other fact about each PR. Only a read that fails outright, such as a network error, keeps the last verdicts.

An unknown key (`version` too), a key without a value, a glob that can't match, a template that breaks the rules for `bots.<login>.find` above, a blank login, and a bot listed twice (case and surrounding spaces ignored) are errors that name their line.

A merge rule that names a bot with no template in the file doesn't break the rules file. That condition alone is Blocked with "No template for greptile-apps[bot] in .github/slice-review.yml". The editor warns about it when you save the rule. When `.github/slice-review.yml` is broken, the warning says Slice can't read the file instead; before the file is read, there is no warning.

Slice edits the file under **Automations → Review settings**: the sensitive paths, the Jev skips, and each bot's template with the live test against recent PRs. Saving shows the diff of `.github/slice-review.yml`, then commits it to the default branch or opens a PR, the same way as the rules file (AM-18). When the file changed on GitHub after you opened the editor, the save is refused, as AM-18 describes. **Reload** here drops your edits and shows the newest file, because this editor holds the whole file.

## Merge comment

When GitHub confirms an automatic merge, the App posts one comment on the PR:

	**Auto-merged** by Slice merge under rule **Docs** (squash, at 4f2a1c9).

	- ✓ Open and not a draft
	- ✓ Not from a fork
	- ✓ No conflicts, and branch protection is satisfied
	- ✓ Required checks passed
	- ✓ No changes requested
	- ✓ Not labelled do-not-merge
	- ✓ Only touches docs/** or **/*.md

The first line has the rule's name as written, the merge method and the first seven characters of the head. Each line after it is one thing the rule met, in reason order: each floor item, the approvals when the rule needs any, then each condition. The App posts the comment once per merge, after the merge succeeds, and never for a merge GitHub refused, a head that moved or a pause. A comment GitHub refuses is logged as an error and not retried. The rule's name and each line show as written: the App escapes Markdown in them, so `docs/**` isn't bold and `@name` mentions no one. When the lines would pass GitHub's length limit for a comment, the last line says how many were left out. The decision log keeps the same lines with the merge, and Slice's queue history lists them under the merged entry.

## Share a personal rule

**Share this rule** in the editor of a saved personal merge rule copies the rule into `.github/slice-merge.yml`, through the same diff, commit or PR save as AM-18.

- A direct commit removes the personal copy at once.
- A PR keeps the personal copy, marked "Sharing in pull request #n" with a link. A personal rule only adds steps, so the copy does no harm. Slice removes it once the default branch's file holds a rule of that name. When the PR closes without merging, the mark clears and the rule stays personal. While the mark is on, the editor's Save is off with the reason: edits would be lost when the PR lands. Delete stays allowed and clears the mark.
- Sharing goes one way. To make a shared rule personal, delete it and add it again.

**Share this rule** is disabled, with the reason, while the editor has unsaved changes, when the rule uses a personal-only condition (all files reviewed, no unpublished comments), when the shared rules can't be read or saved, and when a shared rule already has the same name.

## Floor

Every merge rule also requires all of the following. The editor shows them as locked rows.

- Not a draft, and not from a fork.
- GitHub reports the PR as mergeable: no conflicts, and branch protection is satisfied.
- Required checks have passed on the head. When several runs share a name, the worst result counts, unless they are re-runs in one check suite: then the newest counts.
- No outstanding requests for changes.
- No `do-not-merge` label.
- Automatic rules only: the PR doesn't change `.github/slice-merge.yml`, `.github/slice-review.yml`, a file under `.github/workflows/` or a CODEOWNERS file (`CODEOWNERS`, `.github/CODEOWNERS` or `docs/CODEOWNERS`). Paths compare ignoring case, and a renamed file counts under its old path too. Such a PR is Blocked with "Changes the merge rules (.github/slice-merge.yml): merge it in Slice or on GitHub", so a PR can never loosen the rules that judge it.

When a PR changes more files than GitHub lists (3,000), the path, size, risk and Jev conditions and the rules-file floor item are Blocked with "Too many changed files to read".

## Conditions in the first pass

| Group | Condition | Exists today |
| --- | --- | --- |
| Who and where | Author, base branch glob, head branch glob, label present | Yes |
| Who and where | Label absent | New |
| What changed | Any file matches, fewer than N lines, risk tier | Yes |
| What changed | Only touches, never touches, at most N files | New |
| Review | N approvals of the head, approved by a named person, no unresolved threads | New |
| GitHub | Named checks passed | New |
| Slice | Two-way doors only, declared door matches assessed door | Yes, plus the poster check |
| Bots | Bot score: bot login and minimum, current for the head. The template with one `{n}` comes from the review settings. | New |
| Jev | A statement about the changed code, scored at or above a minimum (`at_least`) or at or below a maximum (`at_most`) | New |
| Personal **Ask me** only | All files reviewed, no unpublished comments | New |

Later: approved by a team, no AI findings above a chosen severity, time windows.

## Tickets

Each ticket lists what changes, when it's done, and what it depends on. IDs are stable. Don't renumber them.

### Phase 0: spikes

**AM-01 · Jev spike**
Run about 20 statements with known answers through Jev against real changes from this repository. Include statements asked both ways ("makes network calls" with `at_most`, "makes no network calls" with `at_least`), and code sent as the new version alone and as before and after.
- Done when: a short table in this file shows each statement's score and expected answer, and states which phrasing and code format to use.
- Lifts the **Ask me** only limit on Jev if at least 18 of 20 are right.
- Result: 20 of 20 right in every combination, so the limit is lifted. Write statements the positive way and send the new version alone, as the App and Slice already do. That combination kept the widest margin from its threshold.
- Before you save an automatic rule with a Jev condition, update Slice and upgrade the merge App (`slice-merge --app <name> upgrade`). An older App refuses the whole rules file, so every PR is Blocked with the rules file's error, "Jev conditions are allowed only in Ask me rules until the Jev check is proven", until the App is upgraded. An older Slice shows that error in its queue but doesn't stop the upgraded App.

Each statement was asked of one chunk that `slice_core::rules::jev::chunks` cut from a real commit, with the request body from `jev::request` and `jev-1.16.0`. A statement that should be true is right at 0.7 or more, and one that should be false at 0.3 or less, the thresholds the [rules file](#rules-file) suggests. Splitting at 0.5 gives the same counts. The product has no before and after format, so the spike sent the same region from the parent commit above the chunk, each under a `// Before this change:` or `// After this change:` line.

| Combination | Right | Smallest distance from its threshold |
| --- | --- | --- |
| Positive, new version alone (the product today) | 20 / 20 | 0.22 |
| Positive, before and after | 20 / 20 | 0.16 |
| Negative, new version alone | 20 / 20 | 0.13 |
| Negative, before and after | 20 / 20 | 0.11 |

| Statement (positive form) | Change | Should be | Positive, new | Positive, before/after | Negative, new | Negative, before/after |
| --- | --- | --- | --- | --- | --- | --- |
| makes network calls | `0239362` `crates/slice-merge/src/read.rs:182-214` | true | 0.99 | 0.98 | 0.01 | 0.01 |
| changes a pull request on GitHub | `0239362` `crates/slice-merge/src/read.rs:182-214` | false | 0.02 | 0.03 | 0.99 | 0.98 |
| makes network calls | `3128e5f` `src/views/review/whiteboard.rs:205-223` | false | 0.01 | 0.01 | 0.99 | 0.99 |
| makes network calls | `0239362` `crates/slice-merge/src/jev.rs:292-305` | false | 0.01 | 0.01 | 0.99 | 0.99 |
| retries a failed request | `5a88b04` `src/jev.rs:159-191` | true | 0.94 | 0.95 | 0.02 | 0.02 |
| reads environment variables | `1e00d67` `src/connectors/run.rs:30-51` | true | 0.99 | 0.99 | 0.01 | 0.01 |
| spawns a process | `5a88b04` `src/jev.rs:193-252` | true | 0.99 | 0.98 | 0.01 | 0.02 |
| puts a secret on a process's command line | `5a88b04` `src/jev.rs:193-252` | false | 0.04 | 0.07 | 0.94 | 0.94 |
| spawns a process | `1e00d67` `src/connectors/run.rs:103-130` | false | 0.06 | 0.14 | 0.94 | 0.81 |
| uses unsafe code | `8b12e36` `crates/slice-core/src/job/session.rs:438-494` | true | 1.00 | 1.00 | 0.00 | 0.00 |
| uses unsafe code | `6684d09` `crates/slice-core/src/rules/bot.rs:702-720` | false | 0.03 | 0.03 | 0.98 | 0.97 |
| holds a lock while it waits for a child process to exit | `8b12e36` `crates/slice-core/src/job/session.rs:95-117` | true | 0.97 | 0.97 | 0.04 | 0.04 |
| holds a lock while it makes a network call | `0239362` `crates/slice-merge/src/jev.rs:343-411` | false | 0.08 | 0.08 | 0.96 | 0.92 |
| writes files to disk | `aea3409` `src/updates/feed.rs:133-173` | true | 0.98 | 0.98 | 0.01 | 0.02 |
| writes files to disk | `8a0e5f8` `crates/slice-core/src/job.rs:284-308` | false | 0.00 | 0.01 | 0.99 | 0.99 |
| writes files to disk | `ee4224a` `crates/slice-core/src/read.rs:328-368` | false | 0.02 | 0.03 | 0.90 | 0.84 |
| checks its input before passing it to a command | `ee4224a` `crates/slice-core/src/read.rs:328-368` | true | 0.97 | 0.98 | 0.17 | 0.15 |
| starts a thread | `fd16a34` `src/ai/ask.rs:69-91` | true | 0.99 | 0.99 | 0.01 | 0.01 |
| waits for the thread it starts to finish | `fd16a34` `src/ai/ask.rs:69-91` | false | 0.02 | 0.03 | 0.99 | 0.98 |
| sleeps in a loop while it waits | `8b12e36` `crates/slice-core/src/job/session.rs:348-413` | true | 0.95 | 0.96 | 0.04 | 0.04 |

The negative forms were "makes no network calls", "never retries a failed request", "returns without waiting for the thread it starts" and so on. They were right as often, but nearer the thresholds. Before and after added nothing and moved the hardest false case, building a terminal's arguments without running it, from 0.06 to 0.14. Asking the six closest calls again moved each score by 0.02 at most. Twenty cases from one repository can't rule out a miss rate of up to about 14%, so keep a margin: 0.3 and 0.7 are the starting thresholds.

**AM-02 · Evaluation in slice-core**
Move condition evaluation from `src/automations/eval.rs` and `src/automations/risk.rs` into `crates/slice-core`, so the App can build without the desktop UI.
- Done when: `src/automations` calls the moved code, and every existing Automations test passes unchanged.

### Phase 1: shared rule model (slice-core)

**AM-03 · Rules file types and parser**
Add `MergeRules` (version, trusted, rules), `MergeRule` (name, mode, merge method, approvals, conditions) and YAML parsing.
- Done when: the example above round-trips, and an unknown key, a bad glob, an unknown version or a missing field each gives an error naming its line.
- Depends on AM-02.

**AM-04 · Verdict type**
Add `Verdict { Ready, Waiting(reasons), Blocked(reasons) }`, where each reason names its condition and evidence.
- Done when: a PR failing several conditions lists every reason, with Blocked reasons before Waiting ones.
- Depends on AM-02.

**AM-05 · Floor**
Evaluate the floor before a rule's own conditions. It isn't stored in the file and can't be turned off.
- Done when: a test covers each floor reason, using fixture PRs.
- Depends on AM-04.

**AM-06 · Path and size conditions**
Add `only_touches`, `never_touches` and `files_at_most`. `files_at_most` counts every changed file. `lines_under` and the risk tier leave out only lock files such as `Cargo.lock`, matched by file name (`crates/slice-core/src/rules/noise.rs`). Minified and bundled files and source maps count, because they can hide code. `never_touches` ignores case, so `src/auth/**` catches `src/Auth/x.cs`. `only_touches` and `touches` match case exactly. In `only_touches` and `never_touches`, a name with no wildcard and no dot inside its last part, such as `migrations`, is an error that says to write `migrations/**` for the folder or `**/migrations` for a file of that name. A dot at the start or end doesn't count, so `.github` and `.env` are refused too: write `.github/**` or `**/.env`.
- Done when: tests cover a PR that only touches docs, one that also touches `src/`, renamed files (both paths count) and deleted files.
- Depends on AM-04.

**AM-07 · Label absent**
Add `label_absent` (case-insensitive).
- Done when: tested.
- Depends on AM-04.

**AM-08 · Review conditions**
Add `approvals: N`, counting only approvals whose commit is the head, plus `approved_by` and `no_unresolved_threads`. In **Ask me** rules, approvals follow GitHub's review decision instead.
- Done when: tests cover an approval on an older commit (it doesn't count in automatic rules but does in **Ask me** rules), a dismissed approval and a self-approval attempt.
- Depends on AM-04.

**AM-09 · Named checks**
Add `checks_passed: [names]`. A pending check means Waiting. A failed, cancelled or missing check means Blocked. When runs of one name come from different check suites or Apps, the worst result counts. A re-run in the same suite replaces the earlier run.
- Done when: tested with check runs and with commit statuses.
- Depends on AM-04.

**AM-10 · Trusted Slice statuses**
`doors` and `declared_door_matches` count a `Slice / door` status only on the head, and only from a maintainer or someone listed under `trusted`.
- Done when: a status posted by an untrusted user is ignored, and the reason says so.
- Depends on AM-04.

**AM-11 · Bot score**
Add `bot_score { from, at_least }`. It reads the newest post by that bot that speaks for the head: a review body, check run title or summary, or commit status description on the head commit, or a pull request comment last edited after the head arrived. If that comment names commits, one of them has to be the head. A comment names a commit with a link to it (`/commit/` or `/commits/` and 7 to 40 hex characters, as in Greptile's "Last reviewed commit" link) or with a full 40-character SHA standing alone. A short hex word in prose, such as `deadbeef`, names nothing. Links are read from the raw comment, so a Markdown link's target and an HTML `href` count. A short SHA names the head when the head's full SHA starts with it, ignoring case. A comment that names a range counts for either end. CodeRabbit writes one as "between 21cef06 and 256c03d", where both short SHAs are links to the commits. So a bot that started on an older commit, posts after a new push and names the commit it reviewed doesn't score the new head. A comment that names no commit can't be tied to one, so it counts on its edit time alone. The head arrived at the later of two times: when GitHub created the head's first check suite or recorded its force push, and when the App first saw the head on the PR. The App keeps that first sight across restarts and publishes it in its check run, and Slice reads it from there. Without a running App, Slice has only GitHub's time, which a fast-forward push doesn't change. Only the App merges on its own, and it closes that gap itself. The bot's template is `bots.<from>.find` in the [review settings file](#review-settings-file). A template has exactly one `{n}`. A template also needs at least two characters besides `{n}`, one of them a letter or digit, so `{n}/5` is fine and `{n}.` or `x{n}` isn't. A `-` right before `{n}` is refused, because it could only match a negative number. So is a digit, or a point and a digit, right after `{n}` (`{n}0`, `{n}.0/5`), because the score would read it as its own. The template's `{n}` can't sit in anything a post is read without. It is matched against the post's cleaned text: what GitHub shows as the bot's own words, with whitespace collapsed and case ignored. Slice and the App read the post as GitHub-flavoured Markdown, as GitHub does, and leave out what GitHub doesn't show as the bot's words: code (fenced, indented and inline), quotes (alerts such as `> [!TIP]` too), struck text (`~~struck~~` and `~struck~`), image alt text, link reference definitions and link titles, HTML comments, footnotes nothing refers to, the attributes of every HTML tag (`<img alt="…">`: only the text between tags is read; block tags such as `<p>`, `<div>`, `<br>` and `<td>` separate words, and other tags join the words around them as on GitHub, so `x<b>y</b>` reads "xy"), and the HTML elements `<blockquote>`, `<q>`, `<pre>`, `<code>`, `<kbd>`, `<samp>`, `<del>`, `<s>` and `<strike>` with their content. An unclosed one of those elements ends where GitHub ends it: `<q>`, `<kbd>`, `<samp>` and `<del>` with their paragraph or list item, `<blockquote>` and `<pre>` with the list item or quote around them, and `<code>`, `<s>` and `<strike>` only at their end tag. An unclosed comment that starts a block hides the rest of the post. GitHub shows `<script>`, `<style>` and `<textarea>` tags, and a few rarer ones, as text, so they are read as text too, and what they hold as GitHub shows it. The text of a `<template>` is read. A footnote that is referred to is read at the end of the post, where GitHub shows it, and HTML left open in a footnote doesn't hide the text after it. Text inside `<details>` is read, because bots put their real summaries there. `{n}` is an integer or a decimal, never negative, and spacing doesn't matter: the post may have a space between any two parts of the template, so `{n}/5` reads "4 / 5". A match needs a character that isn't a letter or a digit, or the start or end of the text, on both sides, so `{n}/5` doesn't read "4/50". When a post matches more than once, its last match counts, which is the bot's most recent score. Across posts, the newest post wins. The template lookup ignores case and surrounding spaces in the login. A `find` key under `bot_score` is an unknown key in the rules file.
- After an upgrade to an App that records first sight, open PRs count from the upgraded App's first poll. A bot score posted before the upgrade stops counting until the bot posts again, so those PRs wait. They never merge early.
- Done when: tests cover a score from an older push, two scores, an edited comment, a comment that names an older commit, no score yet (Waiting), a template without exactly one `{n}` (a parse error in the review settings file) and a bot with no template (Blocked).
- Depends on AM-04.

**AM-12 · Jev condition**
Add `jev [{ statement, at_least | at_most }]`. Each statement takes exactly one of `at_least` or `at_most`, both from 0 to 1. Neither or both is an error that names the line. Split the changed code into chunks: each changed range widened to the block between blank lines around it, at most 120 lines. Lock files and files that match `jev.skip` in the review settings are left out. Minified files, bundles and source maps are read. Changed lines are judged by their new version. A block of lines that a change only removes, with nothing but blank lines in its place, is judged by the removed lines and their context, read from the merge base, also in a file that adds code elsewhere. A changed file that Jev can't read, such as a binary with no diff, makes the condition Blocked and names the file, unless `jev.skip` covers it. A chunk longer than 24,000 characters is Blocked the same way, naming the chunk. A statement with nothing to read is Blocked with "Jev has nothing to read for “…”".
- `at_least` passes only if every chunk scores at or above the number. The reason names the lowest chunk and its score.
- `at_most` passes only if every chunk scores at or below the number. The reason names the highest chunk: "“makes network calls”: src/net.rs:5-7 scored 0.92, must be at most 0.3".
- Write statements the positive way and use `at_most` for what must not be true, as the [rules file](#rules-file) example does.
- Every caller asks `jev-1.16.0`, TypeSafe's long-term support release, through one constant (`slice_core::rules::jev::MODEL`). Results are cached by statement, chunk text and model, so a new model asks again.
- Done when: tests run against a local stand-in Jev.
- Depends on AM-01 and AM-04.

**AM-13 · Combining rules**
Given every shared and personal rule for a PR, pick the outcome: the shared verdict closest to merging, with an automatic rule winning between two Ready ones (decision 2). A personal rule can only add conditions to a PR that the shared rules already make Ready.

Personal rules can hold Jev statements. The App never sees them, so Slice scores them itself (AM-29 does the same for shared rules on the server). Slice uses the desktop Jev client and the key connected in **Settings → Guided review → Connect Jev**, with the same files, chunks, request and model as the App. It asks only for PRs where that personal rule is one of your steps, each time such a PR gets a new head, and reads every head's files again when the review settings change which files Jev skips. Scores are cached on this device in `jev-scores.json` (mode 0600) by statement, chunk text and model, so reopening a PR or restarting Slice asks nothing again. The step shows each statement with the chunk that decides it and its score. A statement a shared rule that applies to the PR also names is the App's to score; its line is marked "Scored by the merge App". **Re-run** shows when Slice scores at least one of the step's statements, and asks again for the current head without the cache. After a run that failed partway, it keeps the scores that run got and asks only for the rest. Without a key, the step waits with a link to Settings. A refused key says so. A rate limit or another error waits until **Re-run** or a new head. If GitHub won't give the PR's merge base, the step says Slice couldn't read where the PR branches from, and tries again on the next refresh or **Re-run**.
- Done when: tests cover two matching rules, a personal rule that would loosen merging (ignored, with a warning) and no matching rule (no verdict).
- Depends on AM-05.

### Phase 2: Slice desktop

**AM-14 · Read shared rules**
For a connected repository, read `.github/slice-merge.yml` and `.github/slice-review.yml` from the default branch on each inbox refresh. Show parse errors where the rules and the review settings appear.
Slice reads each PR's reviews, comments, labels and checks with one GitHub query. When GitHub holds more than that query returns, Slice reads the rest over REST, up to 3,000 of each. When it can't, the row waits with "Slice couldn't read every review" (or comment, label or check on the head), and **Merge** stays off.
- Done when: editing the file on GitHub changes Slice's verdicts within one refresh. A rules file that exists only on a PR branch has no effect.
- Depends on AM-03.

**AM-15 · Live queue**
Open the existing queue (`src/views/pull_requests/auto_merge/queue.rs`) for connected repositories. Show every open PR and draft regardless of inbox filters, Ready, Waiting and Blocked counts, every reason, and a link to each PR. Keep the demo data for the demo repository only.
- Done when: the queue matches the verdicts the tests expect for a fixture repository, and the `auto-merge` scenes render.
- Depends on AM-13 and AM-14.

**AM-16 · Rule editor: modes and locked floor**
Each rule in the editor shows whether it's shared or personal, an **Ask me** / **Merge automatically** switch, the merge method, an approvals count and the floor as locked rows.
- Done when: the scenes render, and personal-only conditions can't be added to shared rules or to automatic rules.
- Depends on AM-13.

**AM-17 · Editor: new conditions**
Add editor rows for the conditions from AM-06 to AM-12, with plain-language summaries. The bot score row holds the bot and the minimum. The Jev row holds each statement with **should be true** (`at_least`) or **should be false** (`at_most`) beside it, and the number next to that. A new statement starts at 0.7 when it should be true and at 0.3 when it should be false. When the review settings have no template for that bot, the row shows a gold line, and saving the rule warns. The live template test sits next to each bot's template in **Review settings**.
- Done when: each condition can be added, edited and removed, and the preview updates.
- Depends on AM-16.

**AM-18 · Save shared rules**
Saving a shared rule commits `.github/slice-merge.yml` to the default branch, or opens a PR when the branch is protected or you choose to. Show the diff before saving. A save never writes over a file that changed on GitHub since you started editing: the dialog says "The file changed since you started editing" and offers **Reload**. Reload keeps your rule's edits and puts them on the newest file, and the next save shows the new diff. **Create file** is refused when the file now exists.
- Done when: tested against fixture `gh`. A failed push leaves the editor's changes in place.
- Depends on AM-16.

**AM-19 · Missing status warning**
Warn when a shared rule needs a Slice status that none of your personal rules post, for example a door rule with no automation that runs Guided review.
- Done when: the warning appears and clears in the editor.
- Depends on AM-16.

**AM-20 · Merge button for Ask me rules**
A Ready PR shows **Merge** in the queue. Clicking it reads the PR again at its latest head: its state, labels, reviews, checks and comments are read afresh, and only facts that never change for a head, such as its changed files and when it arrived, come from what Slice already read. Slice judges that read with the queue's rules and review settings files, as the last refresh read them, and your personal rules. It sends the merge only when an Ask me rule is still Ready and every personal step is done. Right before the merge it checks that the PR is still open at the same head and base branch, and it sends the merge with the head SHA pinned, so a push in between makes the merge fail instead of merging unchecked code. As for the App (AM-25), what remains is the moment between that read and GitHub handling the merge, where branch protection covers required checks and required reviews.
A "Not merged: …" note clears once the row's head or verdict changes.
- Done when: tests cover a push between evaluating and clicking, and a failed merge showing GitHub's reason.
- Depends on AM-15.

### Phase 3: the App (`crates/slice-merge`)

**AM-21 · Crate and GitHub App sign-in**
A new binary crate reads its config: App ID, key path, state folder and polling interval. It signs a JWT and exchanges it for an installation token for each installation.
- Done when: `slice-merge check` prints the installations and repositories it can see, with no key material in logs or error messages.

**AM-22 · Poller**
Every polling interval (30 s by default), list each installed repository's open PRs, rules file, reviews, checks, statuses and comments. Skip archived repositories, which GitHub makes read-only. Use conditional requests, and only re-evaluate PRs whose state changed. In a repository without a rules file, read only the open PRs and their check runs.
- Done when: a fixture GitHub test shows one evaluation per change, and an unchanged repository costs only "not modified" responses.
- Depends on AM-21 and AM-03.

**AM-23 · Check run**
Post or update a `Slice merge` check run on each PR's head with the verdict and its reasons. Its `output.text` is a machine-readable HTML comment that GitHub doesn't show. It holds the head, the time the App first saw it, and each Jev statement's lowest and highest chunk scores. Slice reads it for shared Jev results and the head time, and reads it again only when the run's status, conclusion, times, title or summary change.
- Done when: the check run text matches the reasons in Slice's queue for the same fixture.
- Depends on AM-22 and AM-13.

**AM-24 · Bad rules file**
If the rules file is missing, unreadable or the wrong version, merge nothing in that repository, and put the error on every PR's check run. Unreadable includes a folder, a symlink, a file over 1 MiB and a file that isn't UTF-8. A review settings file that can't be read does the same, and the check run names `.github/slice-review.yml`. A missing review settings file is not an error.
- Done when: tested.
- Depends on AM-23.

**AM-25 · Automatic merge**
When an automatic rule's verdict is Ready, merge with the rule's merge method and the head SHA pinned. The poll reads every open PR in a repository before it acts on any, so a verdict can be many requests old. Right before the merge the App reads the PR again, the same way the poll reads it, and judges it again with the same rules and review settings files. It merges only when the same rule is still Ready on the same head and base. Otherwise it logs the merge as cancelled, with the reason the new verdict gives, and the next poll judges the PR again. Jev isn't asked again: its scores for the same head and statements come from the App's memory. When an earlier merge in the same poll cancelled the merge, the App polls that repository again 2 seconds later instead of waiting for the interval, and up to 3 times more while GitHub is still checking whether the PR can merge. What remains is the moment between that last read and GitHub handling the merge. In that moment the pinned head covers a push, and GitHub's branch protection covers required checks and required reviews. Another change in that moment, such as a new label, isn't seen. The rules and review settings files are read once per poll, so a change to them, such as a removed rule, applies from the next poll. Record each attempt and its outcome. After a successful merge, post the [merge comment](#merge-comment).
When GitHub refuses the merge, the App sends it again after 10 minutes, or as soon as the head, the PR or the base commit changes. It logs the refusal once while GitHub's message stays the same.
- Done when: tests cover a successful merge, a push during the merge (which fails safely), a change a rule sees between the poll's read and the merge (cancelled), and GitHub refusing the merge (shown on the check run, sent again only after 10 minutes or a change). The comment is posted once, only after a successful merge.
- Depends on AM-23.

**AM-26 · Update behind branches**
For an automatic rule that needs zero approvals, when GitHub reports a PR as behind its base and being behind is the only reason the verdict is Waiting, ask GitHub to update the branch, then evaluate the new head as usual. A PR that someone has to act on is never updated.
- Done when: tested. Rules that need approvals stay Blocked with "Behind main".
- Depends on AM-25.

**AM-27 · Pause and resume**
`slice-merge pause [repository | --all]` and `slice-merge resume …` write the state folder. The poller checks it before every merge, and a paused repository's check runs say "Paused". A pause also stops branch updates (AM-26), unless it was made with `--keep-updating-branches`.
- Done when: a merge already decided but not yet sent is cancelled by a pause.
- Depends on AM-25.

**AM-28 · Decision log**
Append every verdict change and merge attempt to a log in the state folder. `slice-merge log [repository]` prints it as JSON lines.
- Done when: the log survives a restart and is capped in size.
- Depends on AM-25.

**AM-29 · Jev on the server**
Read the App's Typesafe key from a file only the service user can read, and run AM-12 on the server for shared rules. Cache results across restarts. The App reads a PR's changed files up to 3,000; past that, Jev isn't asked and the condition is Blocked. Jev isn't asked about a PR from a fork either, because the [floor](#floor) blocks it under every rule: up to 3,000 files, the condition waits with "Jev doesn't score pull requests from forks", with or without a key. In Slice, a shared rule's Jev statement is met once the App's `Slice merge` check run reports scores for the current head. Until then, or when the report is for another head or from an App Slice doesn't trust, it waits with "Checked by the merge App". Slice trusts the merge App it set up for the owner, or any App but GitHub Actions when it set up none.
- Done when: the server stand-in test passes, and a missing key turns every Jev condition Waiting with "Jev isn't set up on the server".
- Depends on AM-12 and AM-22.

**AM-30 · Optional webhooks**
When a webhook secret is configured, listen on a local port, verify each delivery's signature and wake the poller for that repository. Ignore deliveries that are duplicates or fail verification.
- Done when: tests cover a signed delivery (it wakes the poller), an unsigned one (rejected) and a missed delivery (picked up by the next poll).
- Depends on AM-22.

### Phase 4: setup and control from Slice

**AM-31 · Create the App**
Settings → **Set up merge App** runs GitHub's manifest flow with the permissions the App needs: read and write contents, pull requests and checks, read statuses and metadata. Slice receives only GitHub's one-time code for the new App, never its private key.
- Done when: the code is held only in memory until AM-32 passes it to the server, and the key never reaches Slice.
- User docs: [Set up the App from Slice](MERGE_APP.md#set-up-the-app-from-slice).

**AM-32 · Deploy to the server**
Over the existing SSH connection, copy the `slice-merge` binary for the host's platform and run `slice-merge install` with GitHub's one-time code on its standard input, never on the command line. The server exchanges the code with GitHub for the App and its private key, writes the key as `app.pem` (mode 0600) and the config, and starts the App as a user service (`systemd --user` on Linux, `launchd` on macOS).
- Done when: setup on a fresh host leaves the service running without the key ever reaching Slice, and running it again upgrades in place. **Upgrade** in Slice installs the `slice-merge` that Slice carries, with `slice-merge upgrade`, and keeps the App's key, config and state.
- Depends on AM-21 and AM-31.
- User docs: [What lands on the server](MERGE_APP.md#what-lands-on-the-server) and [Upgrade the App](MERGE_APP.md#upgrade-the-app).

**AM-33 · Install on repositories and show status**
Open GitHub's install page for the new App. The queue header shows "Merge App: running on `<host>`, last poll 12 s ago", or why it isn't running.
- Done when: a stopped service shows as stopped within one refresh.
- Depends on AM-32.
- User docs: [Check the App's status](MERGE_APP.md#check-the-apps-status).

**AM-34 · Pause switch in Slice**
The queue and Settings get **Pause** for one repository and for everything, sent over SSH (AM-27), with a **Keep updating branches** switch that is off by default. A banner shows who paused and when.
- Done when: pausing and resuming takes effect before the App's next merge.
- Depends on AM-27 and AM-33.
- User docs: [Pause the App](MERGE_APP.md#pause-the-app).

**AM-35 · Log in Slice**
Show the App's decision log for the repository in the queue's history panel. A merge lists the lines of its merge comment.
- Depends on AM-28 and AM-33.
- User docs: [Read the decision log](MERGE_APP.md#read-the-decision-log).

**AM-36 · `slice-merge setup`**
A terminal version of AM-31 to AM-33 for people who prefer SSH.
- Depends on AM-32.
- User docs: [Set up the App from a terminal](MERGE_APP.md#set-up-the-app-from-a-terminal).

### Phase 5: verification and docs

**AM-37 · Live run in a throwaway repository**
Install the App on a throwaway repository. Exercise automatic docs merges, an **Ask me** merge, a push during a merge, a withdrawn approval, a behind branch, a bad rules file, pause, and a status posted by an untrusted user.
- Done when: every case behaves as specified, and the results are written down in the checklist.
- Depends on all of the above.

**AM-38 · User docs and checklist**
Write user-facing setup and rule docs, update `docs/DESIGN.md` for the queue and editor, and point section 3 of the checklist at these tickets.
- User docs: [MERGE_APP.md](MERGE_APP.md), covering setup, the server layout, pause, the log, webhooks and writing rules.

## Later

These items aren't in the first pass, but they aren't dropped either. Each starts when its trigger happens, not on a date. When one starts, give it the next free ticket ID (AM-39 onwards), split it into tickets the same size as the ones above, and move it out of this table.

Review this table whenever a phase finishes. When AM-37 passes, start with the first row.

| Order | Item | Starts when | What it needs | Why it waits |
| --- | --- | --- | --- | --- |
| 1 | **No AI findings above a chosen severity** | The first pass ships: AM-37 passes. | Slice posts a `Slice / AI review` status on the head with the worst severity. A new condition reads it, and AM-10's poster check covers who posted it. | It adds a new status format that other tools may start depending on. |
| 2 | **Approved by a team** | A repository you use has more than one or two reviewers, or its branch protection requires a team review. | Permission to read organization members, so every installation has to accept the new permission. A cache of team membership. | Named people (AM-08) cover small teams. |
| 3 | **Time windows** (no merges on Friday afternoons, release freezes) | You first need a freeze. Until then, pause by hand (AM-34). | A time zone and a schedule format in the rules file, and a reason that says when the window opens. | Pause covers the urgent case. |
| — | **Lower-is-better bot scores** (`at_most`) | A bot you rely on reports risk, effort or issue counts, where a lower number is better. | One `at_most` field on `bot_score`, plus tests. | Every bot score used so far is higher-is-better. The field is additive and breaks no rules file. |
| — | **Parsers for individual bots** | A bot you rely on reports something the generic bot score can't read, such as several scores or a table. | One parser per bot, with fixtures taken from that bot's real comments. | The generic bot score (AM-11) handles Greptile and CodeRabbit. A parser per bot breaks whenever the bot changes its wording. |
| — | **Merge queues** | Automatic merges keep stacking up behind each other, so the App spends its time updating branches (AM-26). | GitHub's merge queue on the repository: the App adds Ready PRs to the queue instead of merging them. | Not every GitHub plan or repository has merge queues. AM-26 covers low volume. |
| — | **Agent jobs on a server** | You want door or AI conditions on automatic rules while your laptop is closed, and you accept paying for API keys. | Claude Code or Codex signed in with an API key on the server (checklist item 5.4), and a job runner that the App starts. The Slice server already runs coding tools for remote repositories. | Your subscription sign-in is for individual use. This is a project of its own. |
| — | **Serverless App** | Someone without a server of their own wants to run the App. This is likely tied to distributing Slice beyond private builds. | A second deployment target, plus moving the state folder (pause, log, Jev cache) to storage the platform provides. Agent jobs would run on GitHub Actions. | It's a second deployment to maintain. |
| — | **Org-wide rules** (one file for every repository in an organization) | You keep the same shared rules in several repositories of one organization and they start to drift. | A rules file in the organization's `.github` repository, read for every installed repository, and a rule for how it combines with a repository's own file. | One file per repository covers the first pass, and "shared" means the repository's own file until then. |
| — | **Force push** | Not planned. | — | Decided against in checklist item 4.6. It's listed here only so nobody assumes it's coming. |

Rows without a number start only when their trigger happens, in whatever order the triggers arrive.
