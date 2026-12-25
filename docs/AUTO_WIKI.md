# AutoWiki spec

**Status: accepted on 23 December 2026, built (WK-01 to WK-23, WK-25).** Saving pages, generating the first wiki, keeping pages current after merges, and custom questions, instructions, project notes, Questions for you, and setup copying/sharing are built. WK-24 (the two-week live run) remains. The three [open decisions](#open-decisions) go with their recommendations until someone changes them.

AutoWiki writes a wiki for a repository and keeps it right as pull requests merge. Every page exists to answer questions. Slice supplies the default questions, you add your own, and each merge is a chance to check whether an answer has changed.

This spec replaces the AutoWiki item in section 4 of the [implementation checklist](IMPLEMENTATION_CHECKLIST.md). Each ticket below should be one small pull request.

It has three parts:

1. [How AutoWiki works](#part-1-how-autowiki-works), whatever the setup.
2. [The default setup](#part-2-the-default-setup), for people who just press **Generate wiki**.
3. [Custom questions and instructions](#part-3-custom-questions-and-instructions).

## Decisions

| # | Decision |
| --- | --- |
| 1 | Every page answers one or more questions. Default and custom questions use the same format and the same engine. |
| 2 | A merged PR starts an update. The update then covers everything on the default branch since the last one, direct pushes included, so no page describes code that has since moved on. |
| 3 | Slice finds the affected pages with ordinary code first. The AI then judges that list and can add to it, with a reason. |
| 4 | "No change needed" is a normal result. It's logged with its reason. |
| 5 | AI jobs stay read-only, as they are today. The coding tool returns edits, and Slice checks and saves them. |
| 6 | Jobs read a clean copy of the default branch, never your working checkout. Your current branch, uncommitted work and untracked files such as `.env` stay out of it. Claude Code can read files in that copy and nowhere else. Codex can't be held to it: it reads whatever its read-only sandbox can read, which is most of the disk. |
| 7 | AutoWiki never overwrites a page a person has edited. It offers a diff instead. |
| 8 | Each page records its own commit and sources. If one page fails, only that page falls behind. |
| 9 | A reason ("why") needs a source that states it: a PR, a commit message, a document in the repository, a comment in the code, a YAML file under `.github` or a note from you. Without one, the page leaves the reason out. A reason taken from a code comment is checked again whenever the code around that comment changes. |
| 10 | Generation runs in Slice, through your own Claude Code or Codex sign-in. Merges made while Slice is closed are caught up when it reopens. |
| 11 | Pages are saved on your device first. Sharing them with a team comes [later](#later). |
| 12 | Page titles and groups don't change during an update. New pages, renames and archiving are always proposals. |
| 13 | A page marks its sources with Markdown footnote markers, such as `[^2]`. The sources themselves are stored beside the text, so the page stays plain Markdown that a person can edit. |
| 14 | The first wiki needs no GitHub connection. Updates after merges need the connected inbox, so AutoWiki can be opened while the inbox is connected. |

## User stories

The IDs match the ones we discussed. Tickets use `WK-`.

| # | Story | Tickets |
| --- | --- | --- |
| **How it works** | | |
| AW-01 | As a developer, I want Slice to analyse my repository and write a structured wiki. | WK-05 to WK-10 |
| AW-02 | As a developer, I want the wiki updated after every PR that merges into the default branch. | WK-12, WK-15, WK-17 |
| AW-03 | As a repository owner, I want only affected pages updated, so updates stay fast and cheap. | WK-13, WK-14 |
| AW-04 | As a developer, I want PR descriptions, discussions and commits read, so the wiki records why decisions were made. | WK-12, WK-14 |
| AW-05 | As a reader, I want statements linked to code, commits and PRs, so I can check them. | WK-09, WK-11 |
| AW-06 | As a maintainer, I want pages I've edited protected from replacement. | WK-04, WK-16 |
| AW-07 | As a maintainer, I want to compare and restore earlier versions. | WK-03, WK-04 |
| AW-08 | As a developer, I want outdated text found and removed when functionality goes away. | WK-13, WK-19 |
| AW-09 | As a developer, I want missed merges caught up when Slice reopens, with progress, failures and usage shown. | WK-17, WK-18 |
| **Default setup** | | |
| AW-10 | As a developer, I want a useful wiki without writing a prompt. | WK-08, WK-10 |
| AW-11 | As a developer, I want the structure to suit my project's language, framework and purpose. | WK-08 |
| AW-12 | As a developer, I want diagrams where they help. | WK-09 |
| AW-13 | As a repository owner, I want to see the pages and the likely size of the job before it runs. | WK-01, WK-10 |
| AW-14 | As a repository owner, I want to turn default questions on or off. | WK-10 |
| **Custom setup** | | |
| AW-15 | As a developer, I want to add questions that AutoWiki answers and keeps current. | WK-20 |
| AW-16 | As a repository owner, I want to control tone, depth and focus. | WK-21 |
| AW-17 | As a repository owner, I want to supply knowledge the code doesn't hold. | WK-21 |
| AW-18 | As a developer, I want my own sections, with questions under each. | WK-20 |
| AW-19 | As a repository owner, I want AutoWiki to ask me when something important is missing. | WK-22 |
| AW-20 | As a developer, I want to reuse a setup in other repositories. | WK-23 |

## Terms

- **Question:** something a page answers, such as "How do I run the tests?" It's either a default or your own.
- **Setup:** the questions, instructions, project notes and update settings for one repository.
- **Outline:** the proposed list of pages and the questions each one answers, shown before anything is written.
- **Source:** what a statement rests on: lines of code, a PR, a commit, a document in the repository or a project note.
- **Baseline:** the default-branch commit a page was last checked against.
- **Update:** one run that checks the wiki against everything merged since the last run.
- **Page check:** what an update decides for a page: **Change**, **No change**, or a proposal to **Create** or **Archive** it. It isn't called a verdict, because that word already means what the merge rules say about a PR.
- **Proposal:** a change that waits for you to accept, edit or reject it.
- **Your page:** a page whose text a person has edited. Every other page is **managed by AutoWiki**.

## Part 1: How AutoWiki works

### Writing the first wiki

1. **Read.** Slice makes a clean copy of the default branch on the machine that holds the repository. A repository without a remote uses its local default branch.
2. **Plan.** One AI job looks at the repository and the setup, and returns an outline.
3. **Confirm.** You see the outline and can remove pages, rename them or change their questions. Nothing is written until you press **Generate wiki**.
4. **Write.** One AI job per page, at most two at once (the limit Automations uses today). Finished pages appear straight away.
5. **Check and save.** Each page goes through the [checks](#checks-before-saving), including a second, short AI job that looks for reasons without a source, and is saved by itself. If you stop halfway, you keep the finished pages and can resume. Until you resume or dismiss it, **Generate wiki** in any window shows that wiki, so no page is paid for twice.

### Updating after a merge

| Step | What happens | Uses AI |
| --- | --- | --- |
| 1. Notice | A refresh finds that the default branch has moved and that at least one PR merged. | No |
| 2. Group | Slice waits 10 minutes for further merges, then treats them as one update. | No |
| 3. Gather | For each PR: title, description, commits, review discussion and patch. | No |
| 4. Filter | If the changes only touch lock files, generated files or paths you skip, the update ends here with **No change**. | No |
| 5. Find pages | Slice lists each page that the changes could affect ([how](#finding-affected-pages)). | No |
| 6. Judge | One job gives every listed page a page check and a reason. It sees all page titles and questions, so it can add a page that step 5 missed. | Yes |
| 7. Edit | One job per changed page returns small replacements, not a rewritten page. | Yes |
| 8. Check | Slice checks sources, links and edits. One [reason check](#the-reason-check) per changed page looks for reasons without a source. | Yes |
| 9. Save | Each page is saved as a revision or a proposal, and its baseline moves forward. | No |

The baseline moves forward for pages judged **No change** too, and for pages that were never listed, because nothing they cite changed. A page that fails keeps its old baseline, so the next update covers what it missed. So does a page whose text a person saved while the update ran, and a page brought back from the archive gets the baseline from before the change that got it archived.

**Why both code and AI choose the pages.** Tools that leave the choice to the model alone miss pages. In [DoGBench](https://dogbench.ai/paper), a benchmark led by a vendor, in 30.1% of submissions the agent edited the first plausible page and missed others. Code alone misses prose that cites nothing.

### Finding affected pages

A page is listed when any of these is true:

- a changed file is one of its sources, under its old or new name
- the lines it cites are no longer the same (lines that only moved within the file are re-pointed without AI)
- it mentions a `code term` that existed at its baseline and is now gone from the repository
- it links to an archived page, unless you turned down taking that link out
- it takes a reason from a code comment, and the code around that comment changed, even if the comment itself didn't

"The code around it" is the function, type or setting that the comment describes, or the nearest lines when there isn't a clear one. The judge then reads the new code and says whether the comment still holds. If it doesn't, the reason is corrected from another source or removed. The usual rules apply, so a page a person edited gets a proposal. AutoWiki updates its page, never the comment in your code.

A changed file that no page cites goes to step 6 as "not covered by any page", which is how a new subsystem gets noticed.

### Worked example

PR #1524 raises the default ledger timeout from 5 to 8 seconds. Its description says larger refund batches were timing out.

| Page | Why it was listed | Page check | Result |
| --- | --- | --- | --- |
| Ledger integration | Cites the changed line in `src/config/ledger.ts` | Change | Saved. The new value and the reason both link to #1524. |
| Getting started | Cites the same line | Change | A **proposal**, because a teammate edited this page. Their note about local testing stays. |
| Architecture | Cites `src/ledger/client.ts`, which the PR also touched | No change | Logged: "Describes the retry flow, which didn't change." |
| Release process | Not listed | — | Untouched |

### Protecting what people write

- Editing a page makes it **your page**. From then on, AutoWiki only offers proposals for it.
- Restoring an old revision counts as an edit, so the next update can't put back what you removed.
- A proposal shows as a diff with its reason and source PR. You can **Accept**, **Edit** or **Reject** it.
- A page holds one pending proposal. A later update revises it instead of adding a second, and each change keeps a link to its own PR.
- A rejected change is remembered. It isn't offered again until the code it rests on changes again. You can add a reason when you reject, and turn that reason into a standing instruction.
- If you save an edit while an update is running, the update's change to that page becomes a proposal.
- **Let AutoWiki manage this page** hands a page back.

### Checks before saving

| Check | If it fails |
| --- | --- |
| Every cited file and line range exists at the target commit | A range that runs past the end of the file is shortened to it, because jobs are often one line off there. Any other citation like that is dropped. A statement left with no source is removed, but a line that introduces a list, table or code block only loses its marker. |
| A stated reason cites a PR, commit, document, code comment, project note or YAML file under `.github` (issue forms, workflow messages), and the cited lines state it. Text anywhere else in code or settings, such as an error message, doesn't count. | If the words are nearby or elsewhere in that file, the citation is corrected. If nothing states it, the reason is removed. |
| Each replacement matches the current text exactly once | The page is retried once, then marked failed. |
| `[[Page links]]` resolve | New dead links are removed. Links you wrote stay amber, as today. |
| Commands in code blocks appear in the repository or in a project note | The command is marked **Not checked**. |
| The title and group are unchanged | The old ones are kept. |

These checks prove that a source exists. They don't prove that the page describes it correctly, so the reader always shows the source. Code can only check the reasons the AI declares as reasons, and in WK-02 almost every bad reason was one it hadn't declared. That is what the reason check is for.

#### The reason check

After a page is written, created or edited, and before it's saved, a second AI job reads it as numbered sentences. For each reason it returns the source's exact words, or says that nothing states it. Slice looks for those words itself.

- The job also gets a few lines on each side of every cited range, because a citation often stops just short of the comment it rests on. When the words are there, Slice widens the citation.
- Slice searches everything a file or commit message holds, HTML comments included. In a PR's description and discussion it leaves out HTML comments, which GitHub doesn't show, and quoted lines (`>`), which repeat someone else's words. If the job says a sentence is stated but Slice can't find the quoted words, it asks once more before removing anything.
- The second answer only settles the words Slice couldn't find, one answer for each quote. With fewer answers than quotes, the sentence still loses its reasons, and keeps what the second answer says may stay. A reason that the first answer called unstated still goes.
- When a sentence goes, the text around it must still read properly, and its source marker stays if another sentence relies on it.
- When a line that introduces a list, table or code block goes, what it introduces goes too, with the paragraphs and tables inside a list's items. Without "Never do these:", the list would say the opposite.
- Removed sentences are listed with the run, so a person can put one back.
- If the job fails, the page isn't saved as finished. It's retried once, then marked failed.

It checks reasons, not facts. Showing the source of every statement is still how a reader catches a wrong fact.

A "statement" here is a paragraph, list item or table row. One that never had a source is kept, and the Sources list says how many there are.

PR text is untrusted: anyone who can open a PR can write in it. A PR's title, description and discussion can prove a reason only in the words of people who can write to the repository. Words of outside contributors and bots are read, but prove nothing. For their PRs, only the commit messages that reached the branch count. The text is sent fenced and labelled as data, as guides do today. Jobs can't write files, and Slice drops any reply that doesn't fit the expected format.

### Freshness

Slice counts changes to the code a page cites. It doesn't use the page's age.

- **Current:** nothing the page cites has changed since its baseline.
- **Behind:** "2 merged changes touch this page's sources". Links to them, with **Update now**. Commits pushed without a PR count too.
- **Update failed:** the reason, and **Try again**.

While Slice can't read what merged, for example when GitHub isn't connected, no page says **Current**.

Slice reads the default branch, so a page never says that a change has been released or deployed.

### When things go wrong

| Situation | What Slice does |
| --- | --- |
| Slice was closed | On reopening, runs one combined update for everything missed. |
| Usage limit reached or signed out | Stops, keeps finished pages, says why, and tries again at the next merge or when you ask. |
| Too many pages for the limit | Updates none of them automatically. Shows "12 pages need updating" with **Update 12 pages**. |
| The baseline commit no longer exists (rewritten history) | Explains it and offers a rebuild. Never rebuilds without asking. |
| A rebuild was stopped or interrupted | Waits. **Go on** writes the pages that are left, and **Update now** returns to ordinary updates. |
| The patch is too big to send | Sends the file list and lets the job read files in the clean copy. |
| GitHub is unreachable | Waits. The existing pages stay readable. |

### What's stored

One folder per repository in Slice's config folder, written the way AI job results are. A file that can't be read is set aside, never overwritten.

| File | Holds |
| --- | --- |
| `setup.yml` | This device's [setup](#setup-file) |
| `repo-setup.yml` | The approved copy of the repository's `.github/slice-wiki.yml`, when you chose to use it |
| `repo-setup-state.json` | Which hash of `.github/slice-wiki.yml` you approved or kept your device setup over, and the repository's readable name for **Copy setup from…** |
| `questions.json` | **Questions for you** (waiting, answered and skipped) |
| `wiki.json` | Default branch, last commit processed, and whether automatic updates are paused |
| `pages/<id>.json` | Title, group, questions, baseline, sources, reasons (each with its source's words and the lines of the comment it comes from), questions the repository doesn't answer, revisions, pending proposal, rejected changes, and who archived it and why |
| `offers/<id>.json` | A page AutoWiki suggests adding, or one you turned down, so it isn't suggested again |
| `drafts/<id>.json` | An edit a person hasn't saved yet, with a `.lock` beside it while a window holds it |
| `lock` | Held while a page is written, so two windows can't overwrite each other |
| `updates/<n>.json` | The first wiki: its planned pages, how each one went, what the checks removed, and each AI job's time and usage. An update adds the PRs covered, and a page check and reason for each page. |

Each revision gains an **origin**: a person, AutoWiki (with the PRs, commit, coding tool and model), an accepted proposal, or a restore. This is what decides whether a page is yours.

For a [remote repository](REMOTE.md), the clean copy and the jobs stay on the host. Only page text and sources come back.

## Part 2: The default setup

Open AutoWiki, press **Generate wiki**, check the outline, confirm. No prompts to write.

### Default questions

| Page | Group | Questions | Included when |
| --- | --- | --- | --- |
| Overview | Start here | What does this project do? Who is it for? | Always |
| Getting started | Start here | How do I install, configure and run it? | Always |
| Architecture | Engineering | How is it structured? How do the parts interact? How does data move through it? | More than one main component |
| Project map | Engineering | Where does everything live? | Always |
| One page per main feature | Engineering | What does it do, how does it work and how can it fail? | Up to 6 features |
| Configuration | Engineering | What settings and environment variables are there? | Settings are found |
| Dependencies | Engineering | Which outside services and key libraries does it rely on, and what for? | Outside services are found |
| Decisions | Engineering | What significant choices were made, and why? | PRs or documents state reasons |
| Testing | Process | How do I run the tests and check a change? | Tests are found |
| Contributing | Process | What conventions should I follow? | Always |
| Release and deployment | Process | How is it built, released and deployed? | Build or deploy files are found |
| Troubleshooting | Operations | What known problems exist, and how are they fixed? | Issues, PRs or documents describe them |

- **It adapts.** A Rust library gets public API pages instead of Deployment. A small tool might get four pages.
- **It stays short.** The default limit is 15 pages. Public users of Factory's AutoWiki have cut generated pages by hand, for example [from 59 to 49](https://github.com/Lan-io/Yexun/pull/103).
- **No filler.** There are no statistics, contributor counts, project lore or fun facts. They change on every merge and answer nobody's question.
- **Gaps are shown.** If AutoWiki can't find an answer, the page says so and offers **Answer this**.
- **Diagrams are text at first.** The reader can't draw Mermaid, so flows and structures use a labelled code block, like the sketches in Guided review.

### Default settings

| Setting | Default | Other choices |
| --- | --- | --- |
| When to update | After merges, grouped | Daily, weekly, only when I ask |
| Pages managed by AutoWiki | Save automatically ([open](#open-decisions)) | Ask me first |
| Your pages | Ask me first | Can't be changed |
| Pages per update without asking | 8 | 1 to 40 |
| Automatic updates per day | 6 | 1 to 24 |
| Coding tool, model and effort | Your preferred tool | Any connected one |
| Skipped paths | Lock files, generated files | Your own patterns. Jobs are told to leave those files alone, and no page can cite them |

The numbers are starting points to adjust after WK-02 and WK-24.

### Setup screen

```
AutoWiki · payments-api
11 pages · about 22 AI jobs · Claude Code on this computer

  Start here     [x] Overview             What does this project do? Who is it for?
                 [x] Getting started      How do I install, configure and run it?
  Engineering    [x] Architecture         How is it structured? How does data move?
                 [x] Refunds              What does it do, and how can it fail?
                 [ ] Dependencies         Which outside services does it rely on?
  ...
  + Add a question        Instructions and notes

  Keep it current:  After merges  v
                                              Cancel   [ Generate wiki ]
```

Slice shows the number of pages and jobs: two for each page, one to write it and one to check its reasons. Once it has run some, it also shows a range of minutes taken from them. It doesn't show a price or a share of a usage limit, because WK-01 found that neither can be told beforehand.

### Changes to the AutoWiki screens

The page list, reader, editor and history stay as [designed](DESIGN.md#autowiki-routeautowiki).

- **Reader:** a freshness line under the title, with the source commit. A **Sources** list. A label saying whether the page is managed by AutoWiki or yours.
- **Page list:** a mark on pages that are behind, failed or have a proposal.
- **History:** the source PR beside each AutoWiki revision.
- **Updates:** a new list of runs, each with its PRs, a page check and reason for every page that the changes could affect, and any failures.
- **Sidebar:** AutoWiki also shows while the GitHub inbox is connected. Today only Pull requests, Auto-merge, Automations and Settings do.
- **Pull request:** once merged, a line such as "Wiki: 2 pages updated, 1 proposal".
- **Demo workspace:** keeps its sample wiki.

Each screen has at most one accented action, as the design rules say. The setup screen's is **Generate wiki**, and a proposal's is **Accept**.

## Part 3: Custom questions and instructions

### Custom questions

A custom question is permanent. AutoWiki answers it once, then checks the answer at every merge that touches its sources. For Slice itself you might add:

- How does Guided review generate chapters?
- What prevents an unsafe PR from merging?
- What is stored on this device, and what is sent elsewhere?

If AutoWiki looks for an answer and changes nothing, the question keeps waiting. Updates that start by themselves don't look again until the page's sources change or you add another question to the page. **Update now** always looks again.

Adding one takes a sentence. AutoWiki suggests a page for it, either an existing one or a new one, and you can change that. You can also create your own sections and put questions under them.

Removing a question proposes removing its answer. If a page has no questions left, AutoWiki proposes archiving it.

### Instructions

Instructions shape how every page is written, for example:

- Write for developers who don't know Rust.
- Use British English.
- Always include file paths.

They can't turn off the [checks](#checks-before-saving) or the protection for your pages. Changing them doesn't rewrite the wiki. New text follows them, and **Rewrite with new instructions** applies them to existing pages.

### Project notes

Notes hold what the code can't say, such as who the product is for or why a choice was made. They count as sources, and the reader shows them as "Note from kk, 23 Dec 2026". If a merge appears to contradict a note, AutoWiki asks you about it and leaves the note alone.

### Questions for you

When something important is missing, AutoWiki asks. For example: "PR #1524 raised the timeout to 8 seconds but doesn't say why. Do you know?"

- At most one question per PR, and three waiting at a time.
- Your answer becomes a project note.
- **Skip** drops it for good. The page simply leaves the reason out.

### Setup file

The setup is a readable file with the same format wherever it's kept:

```yaml
version: 1
updates: after_merges          # after_merges | daily | weekly | manual
managed_pages: save            # save | ask
limits: { pages_per_update: 8, updates_per_day: 6 }
skip: ["vendor/**", "**/*.snap"]

defaults:
  off: [dependencies, troubleshooting]

sections:
  - name: Safety
    pages:
      - title: Merging safely
        questions:
          - What prevents an unsafe PR from merging?
          - What happens when the rules file can't be read?

instructions:
  - Write for developers who don't know Rust.
  - Use British English.

notes:
  - text: Slice is for developers who review changes made by AI agents.
    by: kk
    on: 2026-12-23
```

You edit it through Slice's screens. An unknown key or a bad pattern gives an error that names its line.

- **Reuse:** **Copy setup from…** brings over questions, instructions and settings from another repository. Notes stay behind, because they're about one project.
- **Share:** **Share with the repository** saves it as `.github/slice-wiki.yml` through a commit or a PR. As with the merge rules, Slice reads it only from the default branch. Because it is someone else's text, Slice shows it for review before first use and again whenever it changes, and it can never raise update limits above the ones on your device. Once approved, it wins over the copy on your device while your own project notes stay active alongside any shared notes, and you can switch back to your device setup at any time. Notes are included when sharing only if you tick them.

## Open decisions

Each goes with its recommendation until someone changes it.

**1. Should pages managed by AutoWiki save without review?**
Recommended: yes, while the wiki is only on your device. History makes a mistake easy to undo, and reviewing every page is tiring. People in our research leaned towards review first, though, so **Ask me first** is one setting away, and it should be the default once a wiki is shared.

**2. Where should a shared wiki live?**
Recommended: decide after the first version. The likely answer is a separate branch in the repository. Committing pages to the default branch creates noise and can trigger further runs. Letting each teammate generate their own copy costs more and gives different answers.

**3. Is 15 pages the right starting limit?**
Recommended: yes, then adjust after trying it on three real repositories. Adding a page is easy, and people stop reading a padded wiki.

## Tickets

IDs are stable. Don't renumber them.

### Phase 0: spikes

**WK-01 · Usage spike**
Find out what Claude Code and Codex report about tokens and limits for one job.
- Done when: a table here shows what each tool reports, and whether Slice can show an estimate before a run.
- Result: both tools report tokens for every job. Slice can show an estimate in pages, tokens and minutes before a run. It can't say what share of a usage limit the run will take.

Measured on 23 December 2026 with claude 2.1.337 and codex-cli 0.177.3, using the calls and read-only flags Slice uses today, on subscription sign-ins. Slice already receives everything in this table except the answer to `account/rateLimits/read`, which it never asks for. It drops the rest.

| | Claude Code | Codex |
| --- | --- | --- |
| Tokens | On the `result` event: `usage` has `input_tokens`, `cache_creation_input_tokens`, `cache_read_input_tokens` and `output_tokens`. `modelUsage` splits them by model. | `thread/tokenUsage/updated`, after each model reply: `tokenUsage.total` has `inputTokens`, `cachedInputTokens`, `outputTokens` and `reasoningOutputTokens`. `inputTokens` includes the cached ones. |
| Cost | `total_cost_usd` on `result`, at list price. A subscription isn't charged it. | Not reported |
| Limit | `rate_limit_event`, once a job is running, sometimes only at its end: `status`, and `utilization` from 0 to 1 for each window | `account/rateLimits/updated` during a job: `usedPercent` and `windowDurationMins` |
| Reset time | `resetsAt` in the same event | `resetsAt` in the same message |
| Limit before a job starts | No | Yes. `account/rateLimits/read` answers without using AI. |
| Default model | `claude-opus-5-5` | `gpt-6.3-astra` |

One job of each kind, the same prompt sent to both tools, at medium effort:

| Job | Claude Code: new input / cached / output | Cost at list price | Time | Codex: new input / cached / output | Time |
| --- | --- | --- | --- | --- | --- |
| Outline (`honojs/node-server`) | 19,329 / 17,334 / 2,580 | $0.21 | 22 s | 19,644 / 32,407 / 1,637 | 39 s |
| Page (its Overview) | 22,858 / 94,048 / 3,852 | $0.28 | 37 s | 18,089 / 40,331 / 1,622 | 40 s |
| Judge (`topgrade` #2568) | 10,139 / 6,713 / 467 | $0.09 | 7 s | 13,795 / 0 / 119 | 6 s |
| Edit (the same PR) | 19,120 / 16,499 / 1,618 | $0.19 | 16 s | 15,094 / 13,485 / 518 | 15 s |

Jobs of one kind vary a lot, so an estimate should be a range, taken from the jobs Slice has already run. On Claude Code, with the final prompts:

| Job | Jobs run | Middle case: new input / cached / output | Time: middle, and range | Cost at list price: middle, and range |
| --- | --- | --- | --- | --- |
| Write a page | 57 | 29,064 / 164,301 / 5,917 | 52 s, 28 to 113 s | $0.38, $0.15 to $1.05 |
| Read a page for reasons without a source (WK-02) | 32 | 11,554 / 8,626 / 1,441 | 13 s, 6 to 29 s | $0.13, $0.05 to $0.21 |

So reading each page adds about a third to the list price of writing it, and about a quarter to the time. All 185 Claude Code jobs in this spike came to $54.82 at list price. The weekly figure Claude Code reported stayed between 0.56 and 0.58 while they ran, which is too coarse to predict one run from.

**WK-02 · Quality spike**
Run the outline, judge and edit prompts by hand on 20 merged PRs from at least two repositories. Decide the right page checks beforehand.
- Done when: a table here shows the results. Go ahead if at least 18 of 20 updates pick the right pages and no page contains an invented reason.
- Result: **go, as long as a second AI job reads every page before it's saved.** The right pages were picked in 18 of 20 updates, which just meets that half. The spike's own stricter check was missed by one: 10 of the 12 held-back PRs, where the plan wanted 11. Without the reader job, the other half failed twice: pages contained invented reasons, also after the page prompt was revised. With it, two scorers for each page found none on 32 pages it wasn't tuned on. The margin is narrow: a later check leaned towards counting one sentence, whose source is two lines past the lines it cites (see "What the numbers can't show"). The spike used 189 of its 200 AI calls.

Run on 23 December 2026 on Claude Code's default model, `claude-opus-5-5`, at medium effort. The 20 merged PRs came from [topgrade](https://github.com/topgrade-rs/topgrade) (Rust), [llm](https://github.com/simonw/llm) (Python), [node-server](https://github.com/honojs/node-server) (TypeScript) and Slice. Each repository got a wiki of 6 or 7 pages, true at the PR's parent commit. The expected page checks were written and hashed before the first judge ran, by agents that didn't score. An update is right only when exactly the expected pages are marked and nothing else is.

| Measure | Bar | Result |
| --- | --- | --- |
| Updates right, with candidate pages found by code first | 18 of 20 | 18 of 20 |
| Updates right, with every page's text and no candidates | None set | 18 of 20 |
| Invented reasons, first prompts: 27 pages, 16 edits, 2 created pages | 0 | 4: nothing states 3 of them, and 1 cites the wrong lines |
| Invented reasons, revised page prompt: the same 29 pages written again | 0 | 3: nothing states 2 of them, and 1 cites the wrong lines |
| Invented reasons, revised page prompt and reader job: 32 other pages | 0 | 0 |
| Good reasons the reader job deleted by mistake, on those 32 pages | At most 5% | 3, or just under 2% |

The judge prompt was never revised, and the updates weren't run again with the reader job. The judge was right on all 8 tuning cases and 10 of the 12 held back.

| PR | Expected to change | Candidates first | No candidates |
| --- | --- | --- | --- |
| topgrade #2556, replace a date library | Nothing | Right | Right |
| topgrade #2568, skip self-update under WinGet | Self-update | Right | Right |
| topgrade #2590, remove old flags and settings | Configuration, Getting started, Self-update, Steps | Right | Right |
| topgrade #2594, raise the minimum Rust version | Nothing | Right | Right |
| topgrade #2595, remove dependency pins | Nothing | Right | Right |
| topgrade #2634, add a step | Nothing | Right | Right |
| llm #1754, show usage in chat | Nothing | Right | Right |
| llm #1838, commands for OpenAI-compatible endpoints | Configuration | Right | Right |
| llm #1832, fix setup instructions for agents | Nothing | Right | Right |
| llm #1892, load a library later | Nothing | Right | Right |
| llm #1893, read files as UTF-8 | Nothing | Right | Right |
| llm #1895, document an upgrade problem | Getting started | Right | Right |
| node-server #367, move from Bun to pnpm | Contributing, Getting started, Release, Testing | Right | Right |
| node-server #377, a new test helper | Testing | Right | Right |
| node-server #378, Early Hints middleware | Overview, Release | Wrong: also proposed a new page | Wrong: the same |
| node-server #379, replace a test library | Testing | Right | Right |
| node-server #380, a faster path for PATCH | Nothing | Right | Right |
| node-server #394, update a benchmark in the README | Nothing | Right | Right |
| Slice #4, the auto-merge documents | Nothing | Right | Right |
| Slice #5, the merge rules engine | Architecture, Project map, and a new page | Wrong: missed Architecture | Wrong: missed Project map |

Code listed 73 of the 138 pages it looked at, though only 17 had to change. It missed one of those 17, which the judge added. With wikis this small, listing candidates cut the judge's list price by 12% and made no difference to how often it was right.

What went wrong with reasons before the reader job:

- The AI declared 179 reasons with a quote. All are stated in the repository, 178 of them in the lines cited. The other 6 of the 7 bad reasons were never declared. The planned check looks only at declared reasons, and only at the kind of source, so it would have caught none of the 7. Looking for the quote in the cited lines would have caught one.
- Most are small and sound right, such as "You also need `hono` itself, because your app is a Hono app". One also got the fact wrong. It said the adapter reads ahead "so it can set `content-length` for small bodies", but size has nothing to do with it.
- The revised prompt asks for the reasons first and then for a list of the page's own unsourced sentences. It fixed the 4 pages it was tuned on. The other 25 went from 0 bad reasons to 3, so the revision didn't lower the rate.
- Deleting undeclared sentences that contain words such as "because" didn't help. Of the 16 sentences deleted this way or because the AI listed them, 6 were good reasons, 7 weren't reasons and 3 were unsupported.
- None of the 16 edits added an invented reason. Every edit applied on the first try.

**The reader job.** It gets one finished page as numbered sentences and can open the files. For each sentence that gives a reason, it returns the words in the cited lines that state it, or says there are none. Slice then looks for those words itself. It deletes a sentence when there are none or it can't find them, and adds a citation when they're outside the cited lines. Before the reader runs, code does the same check on the reasons the page job declared. The bar was written down before its first call. A reason can come from a code comment, a document, a commit message or a PR. What the code does isn't a reason.

- **Tuned on 7 pages**, each with a known bad reason. The reader's answers led to 5 of the 7 sentences being deleted and 1 getting a citation that states it. The code check had already fixed the seventh. The job lost none of the 47 good reasons there, but deleted 2 other sentences.
- **Scored on 32 pages** after the prompt was frozen: 28 newly written, 3 edited and 1 created. The last 4 had been scored before, in earlier rounds. Two fresh agents scored each page as Slice would save it, without knowing what had been deleted. Neither found a bad reason on any page. They counted 160 and 175 good ones.
- **10 sentences were deleted there, and none was a made-up reason.** The scoring counted 3 as good reasons, 6 as true statements that weren't reasons, and 1 as false. Of the 3 good ones, 2 follow from the code but no text states them. The third was the only advice on what to do when a host key has changed. 3 of the 10 deletions left text that reads badly.
- **3 of the 10 were deleted by a fault in the trial's own code.** The reader had found their source, but the code that looks for the quoted words skips HTML comments, and one quote was shortened with "...". The real check must search HTML comments. When the reader says a sentence is stated but its quote can't be found, it should ask again before deleting.
- **6 sentences without a citation of their own got one**, and all 6 hold. 2 of them give a reason.

**What the numbers can't show**

- **How often the reader catches an invented reason.** It dealt with all 6 that reached it on the pages it was tuned on. The 32 scored pages gave it no new one to catch, so they may have been clean without it.
- **That invented reasons are gone.** Zero on 28 new pages can't rule out up to about 1 page in 10 (95% confidence).
- **Where a reason starts.** Two sentences were counted as descriptions of what the code does, and a stricter reading would count them as reasons. "`output_checked*` cannot return real output, so it returns a `DryRun` error" is stated by no text. "Override `prepare()` or `prepare_async()` to run setup" is stated two lines past the lines it cites. A later check agreed on the first and leaned towards calling the second a wrong citation. If either counts, the bar is missed.
- **Whether other facts are right.** The reader checks only reasons. The scorers came across at least 3 false facts without looking for them, such as a page saying Nala runs `update` first, which the code skips.
- **How it works at full size.** The wikis had 6 or 7 pages when the updates were judged, not 15. Twenty cases with 2 misses can't rule out a true miss rate of up to about 28% (95% confidence).
- **An independent view.** The expected answers, the scorers and the jobs used the same written rules and the same family of models.
- **Hostile text.** The three PRs with text addressed to an AI contained nothing hostile.

### Phase 1: a wiki that lasts

**WK-03 · Save pages**
Store pages, revisions and drafts per repository.
- Done when: edit, search, restore and restart work without mixing repositories. This is the open checklist item and is useful without any AI.

**WK-04 · Revision origin**
Record who or what made each revision, and work out whether a page is yours.
- Done when: tests cover edit, restore, accept and handing a page back.
- Depends on WK-03.

### Phase 2: the first wiki

**WK-05 · Clean copy of the default branch**
Fetch the default branch to a private ref, so `origin/main` doesn't move, and check it out in a temporary worktree in Slice's cache, with the repository's Git hooks turned off. Do the same on a repository host, with a new protocol version.
- Done when: the user's checkout, index and remote-tracking branches are unchanged afterwards, untracked files aren't in the copy, and a crash leaves nothing behind after the next start.

**WK-06 · Setup types and parser**
Add the setup format, with default questions as data.
- Done when: the example above round-trips and errors name their line.

**WK-07 · Read the repository for planning**
Collect the file tree, languages, manifests, README and existing docs within a size limit.
- Depends on WK-05.

**WK-08 · Outline**
One job that returns pages, groups and questions.
- Done when: a library, a web service and a small command-line tool give suitably different outlines, and none passes the page limit.
- Depends on WK-06, WK-07.

**WK-09 · Write and check a page**
One job per page, its [reason check](#the-reason-check), and every other check in this spec.
- Done when: a test covers each failed check, using a stand-in coding tool, and each rule of the reason check.
- Depends on WK-08.

**WK-10 · Setup screen and progress**
Outline, question switches, generate, stop and resume.
- Depends on WK-09.

**WK-11 · Sources in the reader**
The Sources list, commit, and links to code and PRs.
- Depends on WK-09.

### Phase 3: updates after merges

**WK-12 · Read what merged**
Slice reads only open PRs today, and a PR that leaves the inbox produces no event. The inbox also stops refreshing when you leave its pages, unless an automation is on, so an active wiki has to keep it going. Compare the default branch with the last commit processed, then ask GitHub which PR each commit came from.
- Done when: merge, squash and rebase merges, direct pushes, and merges by the merge App or on github.com are all found once.

**WK-13 · Find affected pages**
- Done when: tests cover a changed source, a rename, a deletion, lines that moved, a removed name, and code that changed around a comment that didn't.
- Depends on WK-09.

**WK-14 · Judge**
- Done when: every listed page gets a page check and a reason, a reply that leaves one out is retried, and a reason whose code comment no longer holds is corrected or removed.
- Depends on WK-12, WK-13.

**WK-15 · Edit and save**
- Done when: an update that fails on one page of three saves the other two, and the next update covers the third. An edited page goes through the reason check first.
- Depends on WK-14.

**WK-16 · Proposals**
Accept, edit, reject, and remembering rejections.
- Done when: a page a person edited is never changed without a click, including when they save during an update.
- Depends on WK-04, WK-15.

**WK-17 · Schedule, catch-up and limits**
- Done when: twelve merges made while Slice was closed give one update, and the limits hold across restarts.
- Depends on WK-15.

**WK-18 · Updates list, freshness and failures**
- Depends on WK-15.

**WK-19 · New and obsolete pages**
Proposals to create and archive. An archived page keeps its history and can be restored.
- Depends on WK-16.

### Phase 4: custom setup

**WK-20 · Custom questions and sections**
- Depends on WK-10.

**WK-21 · Instructions and project notes**
- Depends on WK-20.

**WK-22 · Questions for you**
- Depends on WK-14, WK-21.

**WK-23 · Copy and share a setup**
- Depends on WK-21.

### Phase 5: verification and docs

**WK-24 · Live run**
Use it for two weeks on Slice's own repository and one other, with real sign-ins.
- Done when: the checklist records how many proposals were accepted, edited and rejected, and a sample of **No change** results has been checked for misses.

**WK-25 · User docs, design rules and glossary**

## Later

| Item | Starts when | Why it waits |
| --- | --- | --- |
| **Share pages with a team** | Someone else needs to read your wiki. | It needs decision 2, and rules for two people's updates meeting. |
| **Preview wiki changes on an open PR** | Updates are accurate enough to trust in review. | Generating before a merge spends usage on PRs that change or never land. |
| **Ask the wiki a question** | Pages are reliable. | Ask AI already answers questions about a change. |
| **Give the wiki to coding agents** | The live run passes. | In [LangChain's own test](https://www.langchain.com/blog/evaluating-openwiki-with-wikibench), wiki plus code beat code alone, but wiki alone did much worse. Agents would need both. |
| **Relevant pages beside Guided review** | Pages have sources (WK-11). | Useful, but not needed to prove the wiki works. |
| **Protect part of a page** | People edit pages often, and proposals pile up. | Protecting whole pages is simpler and safe. |
| **Drawn diagrams** | Text diagrams prove too limited. | Needs a Mermaid renderer. |
| **Updates while Slice is closed** | Agent jobs on a server are built (see [Auto-merge](AUTO_MERGE.md#later)). | Your subscription sign-in is for you, on your device. |
