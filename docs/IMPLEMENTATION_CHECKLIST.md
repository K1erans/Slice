# Slice implementation checklist

Reviewed against `1fc1882` on 13 December 2026. The order below is a recommendation. Tick each item once its stated behaviour works with real data.

**Start with live PR checks.** The same results can explain what blocks a manual merge today and power a read-only Auto-merge queue later.

## Already implemented

- [x] Open, create and clone local repositories. Stage, commit, sync, inspect history, manage branches, stashes and tags, and resolve ordinary text conflicts.
- [x] Connect GitHub, Codex and Claude Code through their CLIs, or continue locally. Remember the preferred coding tool.
- [x] Create, comment on, approve, request changes on, close and manually merge GitHub PRs. Push commits to the current branch.
- [x] Walk real local and PR patches file by file. Save queued GitHub comments and reviewed-file marks across restarts. Flag outdated notes after a push.
- [x] Build Slice for Apple Silicon and update on quit. Mac build 2 (Actions run `49116195112`) passed the updater tests and published the Slice package.

## 1. Connected pull requests

Verified on 15 December 2026 against GitHub CLI fixtures for local and remote repositories. The list and detail reads were also checked read-only against a live public repository. Writes (resolve, reply, merge) have only been exercised against the fixtures.

- [x] Show checks for the current PR commit in the list and detail view. Distinguish passed, failed, pending and unavailable results. Link failures to their logs.
- [x] Show required approvals, requests for changes, conflicts and unresolved discussions beside the merge decision. Refresh them when the PR changes.
- [x] Group replies into threads. Filter resolved, outdated and bot comments, jump to the relevant lines, and support resolving and reopening threads.
- [x] Bring the demo’s suggested edits to live diffs. Preview replacements and deletions before queuing or posting them.
- [x] Restore unfinished review summaries and unqueued comments after restart. Keep the original excerpt when a changed patch makes a draft outdated.
- [x] Open a live PR by URL or number, open it on GitHub, and offer branch checkout with a warning if local work could be affected.

## 2. Guided review and AI tools

Real repositories currently use a [local patch walkthrough](../src/views/review/checkout.rs) or the [connected PR reader](../src/views/pull_requests/guided.rs). The richer [chapter reader](GUIDED_REVIEW.md) and [review tools](../src/views/pull_requests/tools/mod.rs) use examples.

- [ ] Run an explicitly requested review with the preferred Codex or Claude Code connection. Show what will be sent, progress, cancellation, errors and retry. Keep ordinary Diff usable without AI.
- [ ] Generate chapters from the selected local changes, branch or PR revision. Link explanations to real lines and list any files the guide missed.
- [ ] Bring the paired Guided review and full Diff layout to real patches. Preserve the selected file, chapter and comments when switching modes.
- [ ] Generate one-way and two-way door assessments with supporting evidence. Show unclassified changes explicitly. Populate the whiteboard, optional plan comparison and comprehension questions from that review.
- [ ] Restore chapter progress and review memory after restart. On a new revision, keep unchanged work, flag changed sections and avoid reposting feedback.
- [ ] Connect **AI review**, **Custom review** and **Ask AI** to real code. Show the source of each finding and let reviewers dismiss it or queue it for review.
- [ ] Populate **Code tour**, **Semantic changes**, **Commits** and **PR stack** from the actual change. Keep inline feedback attached to the right PR and revision.
- [ ] Let reviewers preview and send selected feedback to their coding tool independently of publishing a GitHub review.

## 3. Auto-merge

The [existing queue and rule editor](../src/views/pull_requests/auto_merge.rs) are a UI prototype. Keep live merging disabled unless the product scope changes.

### Read-only queue for a connected repository

- [ ] List every open PR and draft regardless of inbox filters. Show Ready, Blocked and Drafts counts, every blocker, and a link back to each PR.
- [ ] Save rules and merge method per repository. Preview the effect of edits on current and future PRs without changing GitHub.
- [ ] Use live checks and approvals from section 1, plus changed lines, file-review progress, unpublished comments and risk classifications. Re-evaluate after each push.
- [ ] Verify what Greptile and CodeRabbit actually report. Display the source, scale and revision of each result. Missing or stale required results must block eligibility.
- [ ] Define how each custom criterion is evaluated and who can confirm it. Show the evidence for each result. Invalidate it when the rule or patch changes.

### Only if live automation is approved

- [ ] Decide whether rules run only while Slice is open or also when it is closed. Make that behaviour visible before enabling automation.
- [ ] Require explicit repository opt-in. Recheck permissions, branch protections, required rules and the exact reviewed commit immediately before merging. Block drafts and unknown results.
- [ ] Add pause, a decision history and clear recovery for failed merges. Test changed commits, withdrawn approvals and duplicate events in a disposable repository.

## 4. Repository tools and settings

- [ ] Persist AutoWiki pages, revisions and drafts per repository. Verify edit, search, restore and restart without mixing repositories.
- [x] Define and ship API Bot v1 ([spec](API_BOT.md), [plan](API_BOT_PLAN.md)): `.github/slice-apis.yml` + org registry inheritance, `crates/slice-api` least-privilege 24/7 server App on `crates/slice-app-kit`, quote-verified AI prose extraction, hybrid `file:line` impact mapping, and the three-pane [API Bot view](../src/views/api_bot.rs) + **Settings → API Bot App**.
- [ ] Save the clone folder, default branch, diff font size, whitespace preference and guided-review settings across restarts.
- [ ] Wire review settings to the selected provider. Honour model, effort, standing instructions, test placement and generated-file folding where supported.
- [ ] Implement opt-in background fetch with a visible last result and offline retry. Keep manual fetch available.
- [ ] Decide whether force push belongs in Slice. Keep the confirmation setting disabled while the operation is unsupported.

## 5. Release work and verification

### Implementation

- [ ] Run the full Rust suite on pull requests and pushes. The [Mac workflow](../.github/workflows/macos.yml) currently runs only updater tests on pushes to main.
- [x] Make the [GitHub inbox](../src/github.rs) find Homebrew’s GitHub CLI when launched from Finder, as [sign-in](../src/accounts/cli/process.rs) already does. Test with a minimal PATH.
- [x] Sign with Developer ID, notarize and publish `Slice.dmg` as a GitHub release on every push to main. See the [Mac guide](MACOS.md).
- [ ] If distributing beyond private builds, add API-key sign-in for Claude Code and Codex, or get written approval from Anthropic and OpenAI. Their terms allow a user's own subscription sign-in for individual use only, and AI jobs and automations run through it today.

### Verify existing functionality

- [ ] On an Apple Silicon Mac, launch a fresh Slice install and update a previous Slice build. Confirm settings survive, the new build opens after quitting, and the backup can be restored. Follow the [Mac guide](MACOS.md).
- [ ] Exercise [sign-in](SIGN_IN.md) with real GitHub, Codex and Claude Code sessions. Check cancellation, account switching, restart and disconnection.
- [ ] In a disposable GitHub repository, exercise creation, push, comments, approval, request changes, close and manual merge. Confirm a new commit blocks submission against the old revision.
