# What Slice can learn from Plannotator code review

12 December 2026 · [Plannotator v0.29.29](https://github.com/backnotprop/plannotator/releases/tag/v0.29.29) and Slice before the Collaboration tab update

**Start with review continuity.** If someone reviews 20 files and a new commit changes two, Slice should keep the other 18 marked. A reviewer should be able to quit, reopen the PR and check the two changed files without losing unsent feedback. This fits the existing Pull requests screen.

## What to keep

Slice already has one PR workspace with Conversation, Files changed and Guided review. The [connected inbox](../src/views/pull_requests/guided.rs#L11-L24) uses real GitHub patches. Keep its file walkthrough available without requiring an AI provider. The [GitHub adapter](../src/github.rs#L265-L358) already handles comments on either side of a diff, reviews, close, merge, branch push and PR creation. It checks the reviewed commit before merging.

Slice’s demo also has a distinctive [decision helper](../src/guide.rs#L730-L758) that accounts for blocking comments and high-risk chapters left unread or misunderstood. The [follow-up model](../src/guide.rs#L667-L706) tracks edits to previously submitted comments. Reuse that work when connecting the richer reader to live PRs.

## What to build first

1. **Save a pending review.** Store the account, host, repository and PR number with each draft. Save each inline comment with the reviewed revision, file, side, range and nearby code. Keep immediate posting as an explicit option. Show what will be published before submitting.
2. **Make the next push easy to review.** Compare file versions, retain unchanged marks and list changed files first. Keep unmatched notes visible with the original excerpt. Require a new selection before posting an outdated note inline.
3. **Put checks and open discussion beside the decision.** Show unavailable, pending, failed and passed checks distinctly. Add a thread filter and jump from each discussion to its file.
4. **Connect real local changes and chapters.** Feed local Git and GitHub patches into the same reader. Let generated chapters reference the actual files, with an explicit list of any the agent missed.
5. **Offer an agent destination.** Preview exactly which comments and snippets will go to the agent. Keep this destination separate from posting a GitHub review. Add selected-code questions and optional automated reviewers after that.

## Evidence by workflow

**Partial** means connected Slice handles a narrower version. **Demo only** means the named experience exists with sample data. **Missing** means no equivalent workflow was found in this working tree. The 18 rows are selected opportunities, not a coverage score. The order within a section reflects product judgement.

### Everyday PR review

| Capability | Slice today | Plannotator | Evidence |
|---|---|---|---|
| Draft recovery | **Partial** · Drafts survive PR switches in memory. Disconnecting discards them. A changed head detaches the selected lines and keeps the text. | Restores unfinished reviews after reopening. Comments that no longer match their original lines retain the excerpt and an outdated flag. | [Slice](../src/views/pull_requests/workspace.rs#L94) · [Plannotator](https://github.com/backnotprop/plannotator/blob/v0.29.29/apps/marketing/src/content/docs/commands/code-review.md#L386-L402) |
| Reviewed files | **Partial** · Guided review tracks files by index and clears every mark when the head changes. | Saves viewed marks independently of drafts, keeps unchanged files marked across pushes and can sync viewed state with GitHub. | [Slice](../src/views/pull_requests/workspace.rs#L219) · [Plannotator](https://github.com/backnotprop/plannotator/blob/v0.29.29/apps/marketing/src/content/docs/commands/code-review.md#L237-L255) · [Details](https://docs.plannotator.ai/open-source/workflows/pull-requests) |
| Pending review | **Partial** · Each saved line comment posts immediately. The verdict and summary go in a separate request. The demo has richer follow-up logic. | Collects annotations before submission. A reviewer chooses whether to send them to the forge or the agent. | [Slice](../src/github.rs#L334) · [Plannotator](https://docs.plannotator.ai/open-source/workflows/pull-requests) |
| Checks and discussion | **Partial** · The live feed combines issue comments, review summaries and inline notes chronologically. Live check results and thread status are absent. | Shows CI checks and lets reviewers search discussion, filter by author and hide bot, resolved or outdated comments. | [Slice](../src/github.rs#L229) · [Plannotator](https://plannotator.ai/code-review) |
| Suggested edits | **Partial** · The editor has real line, range and general comments. There is no dedicated replacement editor with an original-versus-proposed preview. | Supports token and whole-file feedback, conventional labels, replacement snippets and explicit deletions. | [Slice](../src/views/pull_requests.rs#L185) · [Plannotator](https://plannotator.ai/code-review) · [Details](https://github.com/backnotprop/plannotator/blob/v0.29.29/docs/agent-guides/code-review.md#L747-L749) |
| Find the relevant files | **Partial** · Files changed renders a continuous list. The guide steps through one file at a time. There is no searchable PR file tree. | Searches within the diff, groups code, tests, documentation and generated files, and can hide reviewed files. | [Slice](../src/views/pull_requests.rs#L815) · [Plannotator](https://github.com/backnotprop/plannotator/blob/v0.29.29/apps/marketing/src/content/docs/commands/code-review.md#L293-L303) · [Details](https://github.com/backnotprop/plannotator/blob/v0.29.29/docs/agent-guides/code-review.md#L835-L843) |

### Understanding the change

| Capability | Slice today | Plannotator | Evidence |
|---|---|---|---|
| Local Git review | **Demo only** · Changes, History and local guides use sample data. Git inspects the real branch and head for push and creation, but does not load a local patch. | Compares the working tree against a chosen base, includes untracked work, stages files and reviews a commit or range. | [Slice](../src/views/review.rs#L705) · [Plannotator](https://docs.plannotator.ai/open-source/workflows/local-changes) · [Details](https://github.com/backnotprop/plannotator/releases/tag/v0.29.24) |
| Generated chapters | **Demo only** · The connected guide is a file checklist. Chapters, review memory and the whiteboard use demo data. | Generates ordered chapters and file summaries from a real patch, keeps the diffs annotatable and saves guides for later. | [Slice](../src/views/review.rs#L797) · [Plannotator](https://docs.plannotator.ai/open-source/workflows/agent-reviews) |
| Code navigation | **Missing** · Connected PRs load patch text. A missing patch gets a placeholder. The shared viewer can expand context if it is supplied. | Opens full repository files in tabs and jumps to definitions and references when a checkout is available. | [Slice](../src/github.rs#L249) · [Plannotator](https://github.com/backnotprop/plannotator/blob/v0.29.29/docs/agent-guides/code-review.md#L845-L888) |
| Structural diffs | **Missing** · Slice highlights changed text and words. The demo’s illustrative call stacks do not analyse a live repository. | Identifies moves and refactors, with an optional tree of inferred call changes. Call analysis is syntactic and depends on local source. | [Slice](../src/views/diff.rs#L192) · [Plannotator](https://github.com/backnotprop/plannotator/blob/v0.29.29/apps/marketing/src/content/docs/commands/code-review.md#L274-L291) · [Details](https://plannotator.ai/sem-jiff/) |
| Ask about selected code | **Missing** · A selection opens a line comment. There is no live question panel or provider connection. | Streams answers about selected lines and groups questions by file. Some agent integrations can answer in the originating session. | [Slice](../src/views/pull_requests.rs#L185) · [Plannotator](https://github.com/backnotprop/plannotator/blob/v0.29.29/apps/marketing/src/content/docs/commands/code-review.md#L309-L332) |
| Background reviewers | **Missing** · Slice has demo guide settings and severity-based recommendations, but no model runner for real changes. | Runs review agents and custom skills, then displays findings with severity and reasoning. Repository skills are offered for local reviews. PR reviews use personal skills. | [Slice](../src/views/review.rs#L752) · [Plannotator](https://docs.plannotator.ai/open-source/workflows/agent-reviews) · [Details](https://github.com/backnotprop/plannotator/releases/tag/v0.29.29) |

### Team workflows

| Capability | Slice today | Plannotator | Evidence |
|---|---|---|---|
| Agent handoff | **Missing** · The demo can copy review Markdown. Live submission goes to GitHub. No agent receives or acknowledges feedback. | Sends anchored feedback to the coding agent or terminal. With Inbox running, reviewers can send individual notes or batches and receive replies in context. | [Slice](../src/views/review.rs#L897) · [Plannotator](https://github.com/backnotprop/plannotator/blob/v0.29.29/apps/marketing/src/content/docs/commands/code-review.md#L352-L357) · [Details](https://github.com/backnotprop/plannotator/blob/v0.29.29/docs/agent-guides/code-review.md#L1111-L1124) |
| Stacked PRs | **Demo only** · A simulated stack keeps progress per layer. Connected PRs open independently. | Can inspect a single layer, a range or the combined stack. Provider inline comments are tied to an individual layer. | [Slice](../src/views/review.rs#L805) · [Plannotator](https://docs.plannotator.ai/open-source/workflows/pull-requests) · [Details](https://github.com/backnotprop/plannotator/blob/v0.29.29/docs/agent-guides/code-review.md#L1011-L1014) |
| Cross-repository inbox | **Partial** · One connected repository with Review, Yours and All open filters. No cross-repository queue, recent merged history or live risk ranking. | Collects work across repositories, surfaces changed and failing PRs and offers risk filters based on user-defined rules. | [Slice](../src/views/pull_requests.rs#L87) · [Plannotator](https://plannotator.ai/inbox/review) · [Details](https://github.com/backnotprop/plannotator/blob/v0.29.29/docs/agent-guides/code-review.md#L1000-L1015) |
| Open a PR by URL | **Demo only** · The link picker resolves sample PRs. The connected inbox requires an existing checkout with a supported GitHub.com origin. | Accepts a PR URL and can prepare an isolated checkout for source-aware review, with a diff-only option. | [Slice](../src/views/review/dialogs/open_pr.rs#L114) · [Plannotator](https://docs.plannotator.ai/open-source/workflows/pull-requests) |
| More providers | **Missing** · The live adapter targets GitHub.com. Other hosting services have no live review adapter. | Supports GitHub Enterprise, GitLab, Bitbucket Cloud, Forgejo and Gitea. Provider features vary. | [Slice](../src/github.rs#L108) · [Plannotator](https://docs.plannotator.ai/open-source/workflows/pull-requests) · [Bitbucket](https://github.com/backnotprop/plannotator/blob/v0.29.29/apps/marketing/src/content/docs/guides/bitbucket.md) · [Forgejo](https://github.com/backnotprop/plannotator/blob/v0.29.29/apps/marketing/src/content/docs/guides/forgejo.md) |
| Portable guides | **Missing** · There is no export of an interactive guide and its patch. The demo’s clipboard output is text. | Exports a guide with its exact source patch and progress as HTML, or shares a snapshot by link. | [Slice](../src/views/review.rs#L897) · [Plannotator](https://github.com/backnotprop/plannotator/blob/v0.29.29/apps/marketing/src/content/docs/reference/portable-guides.md) |

## Other useful ideas

- **Visual review.** Plannotator can [compare images by overlay or swipe](https://github.com/backnotprop/plannotator/blob/v0.29.29/docs/agent-guides/code-review.md#L811-L821) and [render Markdown and diagrams](https://github.com/backnotprop/plannotator/blob/v0.29.29/docs/agent-guides/code-review.md#L889-L911) inside code review. Slice already renders Markdown conversations. The file diff still uses text.
- **Dependency review.** [Plannotator summarises JavaScript manifest and lockfile changes](https://github.com/backnotprop/plannotator/blob/v0.29.29/docs/agent-guides/code-review.md#L823-L833). Cargo support would be a useful Slice-specific extension.
- **External findings.** [Plannotator accepts annotations from external tools](https://plannotator.ai/code-review). Use source labels and allow individual findings to be accepted or dismissed before publication.
- **Alternative version control.** [GitButler, Jujutsu and Perforce](https://docs.plannotator.ai/open-source/workflows/local-changes) are relevant if Slice expands beyond Git. Their comparison options vary.

## Scope and verification

Three medium-reasoning agents examined the review interface, agent and repository workflows, and Slice’s Rust implementation. The comparison uses the tagged release, first-party documentation and Slice’s working tree including uncommitted changes. It excludes standalone plan review, unreleased changes and general chat features. This was a source and documentation review. No live reviews were submitted and Plannotator was not installed or benchmarked.

The [agent review guide](https://docs.plannotator.ai/open-source/workflows/agent-reviews) describes global skills only. The [v0.29.29 release notes](https://github.com/backnotprop/plannotator/releases/tag/v0.29.29) clarify that local code review also offers repository skills, while PR review still uses personal skills. An Inbox conversation with an agent is separate from the forge’s discussion thread.
