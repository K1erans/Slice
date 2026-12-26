# Slice implementation checklist

Reviewed against `9080f4b` on 25 December 2026. The order below is a recommendation. Tick each item once its stated behaviour works with real data.

**Start by finishing Auto-merge’s “Still to test” items.** The trial setup was taken down on 22 December 2026, so these need a new App from **Settings → Merge App**. Then do a live run of Guided review and the AI tools: section 2 is built, but tested only against stand-in coding tools and GitHub fixtures. Test placement (5.3) is small and independent.

## Already implemented

- [x] Open, create and clone local repositories. Stage, commit, sync, inspect history, manage branches, stashes and tags, and resolve ordinary text conflicts.
- [x] Connect GitHub, Codex and Claude Code through their CLIs, or continue locally. Remember the preferred coding tool.
- [x] Create, comment on, approve, request changes on, close and manually merge GitHub PRs. Push commits to the current branch.
- [x] Walk real local and PR patches file by file. Save queued GitHub comments and reviewed-file marks across restarts. Flag outdated notes after a push.
- [x] Build Slice for Apple Silicon and update on quit. Mac build 2 (Actions run `49116195112`) passed the updater tests and published the Slice package.
- [x] Open repositories on another computer over SSH through a Slice server on the host. See [Remote repositories](REMOTE.md).

## 1. Connected pull requests

Verified on 15 December 2026 against GitHub CLI fixtures for local and remote repositories. The list and detail reads were also checked read-only against a live public repository. Writes (resolve, reply, merge) have only been exercised against the fixtures.

- [x] Show checks for the current PR commit in the list and detail view. Distinguish passed, failed, pending and unavailable results. Link failures to their logs.
- [x] Show required approvals, requests for changes, conflicts and unresolved discussions beside the merge decision. Refresh them when the PR changes.
- [x] Group replies into threads. Filter resolved, outdated and bot comments, jump to the relevant lines, and support resolving and reopening threads.
- [x] Bring the demo’s suggested edits to live diffs. Preview replacements and deletions before queuing or posting them.
- [x] Restore unfinished review summaries and unqueued comments after restart. Keep the original excerpt when a changed patch makes a draft outdated.
- [x] Open a live PR by URL or number, open it on GitHub, and offer branch checkout with a warning if local work could be affected.

## 2. Guided review and AI tools

Merged in PR #2 on 17 December 2026. Real local changes, branches and connected PRs now get generated guides ([review jobs](../src/views/review/job.rs)) and real [review tools](../src/views/pull_requests/tools/real.rs). Every item is covered by tests that use a stand-in Claude Code or Codex, GitHub CLI fixtures and a local Jev server. None has been run against a live provider yet: see the first item under “Verify existing functionality”.

- [x] Run an explicitly requested review with the preferred Codex or Claude Code connection. Show what will be sent, progress, cancellation, errors and retry. Keep ordinary Diff usable without AI.
- [x] Generate chapters from the selected local changes, branch or PR revision. Link explanations to real lines and list any files the guide missed. Local changes means the whole working tree. Guide line links are checked against the file, not against the changed lines as AI findings are.
- [x] Bring the paired Guided review and full Diff layout to real patches. Preserve the selected file, chapter and comments when switching modes. The Shortcut layout deliberately shows no full diff on a real guide.
- [x] Generate one-way and two-way door assessments with supporting evidence. Show unclassified changes explicitly. Populate the whiteboard, optional plan comparison and comprehension questions from that review.
- [x] Restore chapter progress and review memory after restart. On a new revision, keep unchanged work, flag changed sections and avoid reposting feedback.
- [x] Connect **AI review**, **Custom review** and **Ask AI** to real code. Show the source of each finding and let reviewers dismiss it or queue it for review.
- [x] Populate **Code tour**, **Semantic changes**, **Commits** and **PR stack** from the actual change. Keep inline feedback attached to the right PR and revision.
- [x] Let reviewers preview and send selected feedback to their coding tool independently of publishing a GitHub review.

## 3. Auto-merge

Merged on 21 December 2026 as four stacked PRs, [#4](https://github.com/K1erans/Slice/pull/4) to [#7](https://github.com/K1erans/Slice/pull/7), which replace #3. The [spec](AUTO_MERGE.md) holds tickets AM-01 to AM-38, and [the merge App guide](MERGE_APP.md) covers setup and writing rules. Auto-merge is part of Automations: merge rules share their engine with the self-hosted merge App (`crates/slice-merge`), which merges while Slice is closed. The live trial on [slice-merge-trial](https://github.com/K1erans/slice-merge-trial) passed. The changes made after it are covered by tests, but haven't been tried live (see “Still to test”).

### Read-only queue for a connected repository

- [x] List every open PR and draft regardless of inbox filters. Show Ready, Blocked and Drafts counts, every blocker, and a link back to each PR. The live queue shows Ready, Waiting and Blocked and why (AM-15).
- [x] Save rules and merge method per repository. Preview the effect of edits on current and future PRs without changing GitHub. Shared rules live in `.github/slice-merge.yml` on the default branch and are saved through a previewed diff as a commit or PR (AM-14, AM-16 to AM-18). Personal rules stay on your device.
- [x] Use live checks and approvals from section 1, plus changed lines, file-review progress, unpublished comments and risk classifications. Re-evaluate after each push. Rules cover path, size, risk, label, approval, named-check, door, bot-score and Jev conditions (AM-06 to AM-12). Automatic rules count only approvals of the exact head commit. Personal rules can add “I’ve reviewed every file”.
- [x] Verify what Greptile and CodeRabbit actually report. Display the source, scale and revision of each result. Missing or stale required results must block eligibility. A generic bot score is read through a template in `.github/slice-review.yml` (AM-11). A bot comment that names commits counts only for a head it names; one that names none keeps the edit-time rule.
- [x] Define how each custom criterion is evaluated and who can confirm it. Show the evidence for each result. Invalidate it when the rule or patch changes. Plain-language Jev statements are scored against the code, showing the chunk that decides each one (AM-12, AM-13, AM-29). Since the Jev spike (AM-01) passed, automatic rules can use Jev conditions too ([PR #8](https://github.com/K1erans/Slice/pull/8)). Upgrade the merge App before saving one: an older App refuses the whole rules file, so every PR shows Blocked until it’s upgraded ([details](MERGE_APP.md)).

### Live merging

- [x] Decide whether rules run only while Slice is open or also when it is closed. Make that behaviour visible before enabling automation. A self-hosted GitHub App merges while Slice is closed. Agent jobs still run only in Slice.
- [x] Require explicit repository opt-in. Recheck permissions, branch protections, required rules and the exact reviewed commit immediately before merging. Block drafts and unknown results. The App merges only repositories it’s installed on, at a pinned head (AM-25). Right before merging, it reads the PR again in full and merges only if the same rule is still Ready on the same head and base branch. Every merge rule has a fixed floor (AM-05), an unreadable rules file stops merges (AM-24), and only trusted people’s Slice statuses count (AM-10).
- [x] Add pause, a decision history and clear recovery for failed merges. Test changed commits, withdrawn approvals and duplicate events in a disposable repository. Pause per repository or for everything (AM-27, AM-34), a decision log (AM-28, AM-35), a `Slice merge` check run on every PR (AM-23) and a merge comment. Tried live on the trial repository (AM-37).

### Still to test

- [x] The Merge button in Slice for an Ask me rule. Passed on 21 December 2026 with trial PR #11, merged from Slice’s Merge button (headless run, real GitHub). It merged as a squash commit, `62aad30`, the rule’s method.
- [x] Jev scores from the live service (trial PRs #12, #13). Passed on 21 December 2026 with a real key on the trial App: “makes network calls” scored 0.0 on pure arithmetic (Ready) and 0.99 on a urllib download (Blocked, “jev/fetch.py:1-7 scored 0.99, must be at most 0.3”). This proves scoring works end to end, not the AM-01 spike.
- [x] AM-01 spike: ~20 statements with known answers, table in [AUTO_MERGE.md](AUTO_MERGE.md), decide on lifting Jev's Ask me only limit. Passed 20/20 on 22 December 2026, in every combination of wording and code format (the bar was 18/20). [PR #8](https://github.com/K1erans/Slice/pull/8) lifted the Ask me only limit and added the results table; merged as `b981fe0` on 22 December 2026.
- [ ] A real release workflow run. The [Mac workflow](../.github/workflows/macos.yml) passed on `main` for `9080f4b` (run `51805077569`), building Slice with the merge App for every server platform. Still to check: install that build and confirm Slice offers **Upgrade** to the App from it.
- [ ] On a Mac: the merge App’s launchd install and its server tests. CI only builds them, and the Linux-only test files are gated to Linux.
- [x] Live on the trial repository: the App’s final re-check cancels a merge when a label or review changes in the gap. Label tested live on 21 December 2026 (trial PR #10: cancelled with “Has label wait since the verdict”, merged once the label was removed). A review change needs a second GitHub account, so it’s covered by tests only.
- [x] Live on the trial repository: a real Greptile comment naming an older commit is ignored for a new push. Passed on 21 December 2026 (trial PR #9): a 5/5 score linking the older commit left the new head Waiting, and linking the new head merged it 39 s later. The score came from the user’s own account standing in for the bot.

### Known issues and follow-ups

- [ ] The `Slice merge` check title is cut off mid-word.
- [ ] A PR shows “Blocked: GitHub’s branch protection isn’t satisfied” for one poll when the App’s own check is required. Seen again on trial PRs #9 and #10.
- [ ] Page review threads and required-check contexts past 100.
- [ ] Make `clear_staging` safe with concurrent clients.
- [ ] Keep an unsure setup code across a different owner’s setup or a restart.
- [ ] Add macOS coverage for the merge App integration tests.
- [ ] Run a simplify pass to cut the code size.

## 4. AutoWiki

Merged in [PR #38](https://github.com/K1erans/Slice/pull/38) on 25 December 2026 ([spec](AUTO_WIKI.md), WK-01 to WK-23, WK-25). The PR reports live trials on Slice’s own repository.

- [x] Save AutoWiki pages, history and drafts per repository, without mixing repositories across restarts.
- [x] Write the first wiki from the code, with sources and a second AI check.
- [x] Update pages after merges, and suggest changes to pages you’ve edited instead of overwriting them.
- [x] Support custom questions, instructions, project notes and Questions for you.
- [x] Copy setup between repositories, or share it in `.github/slice-wiki.yml`.
- [ ] Use AutoWiki for two weeks on Slice’s repository and one other, with real sign-ins (WK-24). Record here how many proposals were accepted, edited and rejected, and check a sample of **No change** results for misses.

## 5. Repository tools and settings

- [ ] Define API Bot’s first job, inputs and permissions before replacing the [placeholder](../src/views/api_bot.rs).
- [x] Save the clone folder, default branch, diff font size, whitespace preference and guided-review settings across restarts. Saved in `<config>/settings.json` ([`src/prefs.rs`](../src/prefs.rs)) alongside [guided-review settings](../src/guide/prefs.rs) (except test placement) and `auto_fetch`. Uncommitted in the working tree.
- [ ] Wire review settings to the selected provider. Honour model, effort, standing instructions, test placement and generated-file folding where supported. Model, effort, standing instructions and folding are wired. Test placement is still disabled.
- [x] Implement opt-in background fetch with a visible last result and offline retry. Keep manual fetch available. Off by default in **Settings → Git**, fetches every 5 minutes while visible, pauses while hidden, retries with backoff (30 s, 1 min, 2 min, 5 min) without error toasts, shows the last result in the toolbar and Settings, and keeps manual fetch available ([`src/local/auto_fetch.rs`](../src/local/auto_fetch.rs)). Uncommitted in the working tree.
- [x] Decide whether force push belongs in Slice. Keep the confirmation setting disabled while the operation is unsupported. Decided: no force push ([design rules](DESIGN.md)). The disabled [confirmation switch](../src/views/settings/git.rs) still shows as on.

## 6. Release work and verification

### Implementation

- [x] Run the full Rust suite on pull requests and pushes. The [Tests workflow](../.github/workflows/tests.yml) ([PR #51](https://github.com/K1erans/Slice/pull/51)) runs on both, on Linux. It tests only the packages a change can affect, and every package when `slice-core`, `Cargo.lock` or an unknown path changes. All four packages passed on `main` at `9080f4b` (run `51805077581`). The [Mac workflow](../.github/workflows/macos.yml) still runs only the updater tests.
- [x] Make the [GitHub inbox](../src/github.rs) find Homebrew’s GitHub CLI when launched from Finder, as [sign-in](../crates/slice-core/src/harness/process.rs) already does. Test with a minimal PATH. Merged in [PR #39](https://github.com/K1erans/Slice/pull/39), with a test that uses an empty PATH folder. Not yet tried from Finder on a Mac.
- [ ] If distributing beyond private builds, add Apple Developer ID signing and notarization. Current builds use ad-hoc signing.
- [ ] If distributing beyond private builds, add API-key sign-in for Claude Code and Codex, or get written approval from Anthropic and OpenAI. Their terms allow a user's own subscription sign-in for individual use only, and AI jobs and automations run through it today.

### Verify existing functionality

- [ ] With real Codex and Claude Code sessions, generate guides for local changes, a branch and a live PR. Run AI review, Custom review, Ask AI, Code tour and Semantic changes, then send feedback to the coding tool. Restart, push a new commit and confirm memory carries over without reposting.
- [ ] Turn on an automation in a disposable GitHub repository. Confirm it runs once per push, skips merged and closed PRs, and posts its door status.
- [x] Run the merge App live in a throwaway repository (AM-37): automatic docs merges, a push during a merge, a withdrawn approval, a behind branch, a bad rules file, pause, and a status posted by an untrusted user. Done on slice-merge-trial. The Ask me merge and the later changes are under section 3’s “Still to test”.
- [ ] On an Apple Silicon Mac, launch a fresh Slice install and update a previous Slice build. Confirm settings survive, the new build opens after quitting, and the backup can be restored. Follow the [Mac guide](MACOS.md).
- [ ] Exercise [sign-in](SIGN_IN.md) with real GitHub, Codex and Claude Code sessions. Check cancellation, account switching, restart and disconnection.
- [ ] In a disposable GitHub repository, exercise creation, push, comments, approval, request changes, close and manual merge. Confirm a new commit blocks submission against the old revision.
