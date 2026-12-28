# Slice workspaces

Slice distinguishes work on a real repository from practice with sample data.

## Language

**Local repository**:
A Git checkout on the user's computer. Actions in Slice operate on the same files, branches and history the user sees in their terminal.

**Remote repository**:
A Git checkout on another computer that Slice opens over SSH. Actions in Slice operate on that computer's files, branches and history, the same ones a terminal or coding agent there sees.
_Avoid_: Cloud repository, remote (which Git uses for a push and fetch destination)

**Repository host**:
The computer that holds a **remote repository**, named the way the user's SSH configuration names it.
_Avoid_: Server, box, machine

**Slice server**:
The helper program Slice installs and runs on a **repository host** to read and change a **remote repository** on Slice's behalf.
_Avoid_: Agent, daemon

**Demo workspace**:
The sample repository behind scenes and tests, where Git actions change only the example data. People using Slice never see it.

**Connected inbox**:
Slice's view of GitHub pull requests for a **local repository** or a **remote repository**. It uses the user's GitHub account for reviews and other pull request actions.

**Review thread**:
A discussion attached to lines of a pull request's patch in the **connected inbox**: its first comment, the replies, and whether it is resolved or outdated.
_Avoid_: Comment chain, inline conversation

**Merge readiness**:
GitHub's verdict on whether a pull request can merge now, with the reasons: approvals, requested changes, conflicts, unresolved **review threads** and checks.
_Avoid_: Mergeability, merge status

**Harness**:
The coding tool a user connects to Slice for AI assistance. Users sign in to Codex with ChatGPT or connect Claude Code. GitHub access is separate.

**Preferred harness**:
The **harness** a user chooses as their default when they have more than one connected.

**Checkbox mode**:
Slice's default Changes view, with a checkbox beside each file showing what is staged for the next commit.

**Staged and Unstaged mode**:
An alternative Changes view with separate lists for changes included in the next commit and changes left out. A file with both kinds of changes appears in both lists.

**Guide**:
A reading order for one change, written by the **harness**: the change sorted into **chapters**, each with an explanation next to the real diff, plus the decisions behind it and questions that test the reader's understanding.
_Avoid_: Summary, AI review (that is a separate list of findings)

**Chapter**:
One part of a **guide**: a group of changed files with an explanation and a **door**. The heart of the change comes first, then its effects, then the glue.
_Avoid_: Section, step

**Door**:
How hard a change is to undo. A one-way door is costly or impossible to walk back (a dropped table, a public API, a deletion). A two-way door can be reverted cheaply.

**Declared door**:
The **door** a pull request's author states in its description, under Merge Danger.

**Assessed door**:
The **door** a **guide** gives each **chapter** of a pull request revision.

**AI job**:
A piece of work Slice asks the **preferred harness** to do on a change, such as writing a **guide** or reviewing a pull request. It runs on the computer that holds the repository and never changes the code.
_Avoid_: Agent run, task

**Automation**:
A rule the user builds in Slice that acts when a chosen event happens on a repository and the rule's conditions hold: it starts an **AI job**, sends findings to a **connector**, posts a status, or merges. The same event always gets the same result.
_Avoid_: Trigger (the event is one part of an automation), workflow

**Merge rule**:
An **automation** whose action is merging. Its mode is **Ask me** (Slice shows a Merge button) or **Merge automatically** (the **merge App** merges on its own).
_Avoid_: Auto-merge policy, merge policy

**Shared rule**:
A **merge rule** stored in the repository's `.github/slice-merge.yml` on the default branch. Everyone's Slice and the **merge App** enforce it.
_Avoid_: Team rule, repo rule

**Personal rule**:
An **automation** saved only on the user's own computer. It can run **AI jobs** and make merging stricter, never looser than the **shared rules**.
_Avoid_: Local rule (local means a **local repository**)

**Floor**:
The conditions every **merge rule** gets and nobody can remove: not a draft or fork, mergeable, required checks passed, no requests for changes, no `do-not-merge` label.
_Avoid_: Defaults, base rules

**Verdict**:
What the rules say about one pull request at its **head**: Ready, Waiting (it can still become Ready without anyone acting) or Blocked (someone has to act), with a reason for each unmet condition.
_Avoid_: Status (GitHub's word for a commit status), eligibility

**Head**:
A pull request's current head commit. Every **verdict**, approval, status and score counts only for the head it was made on.

**Merge App**:
The GitHub App the user runs on their own server. It reads the **shared rules**, posts a `Slice merge` check run with the **verdict**, and merges when a **Merge automatically** rule is Ready.
_Avoid_: Bot, merge bot, server (the **Slice server** is a different program)

**Merge queue**:
Slice's list of every open pull request in a repository with its **verdict**. Not GitHub's merge queue feature.

**Connector**:
A command the user defines that Slice sends review feedback to, such as another coding tool.
_Avoid_: Integration, destination

**Plan comparison**:
Writing a **guide** against the reviewer's own words from their latest coding session on the branch, so it can point out where the code departs from what they asked for.

**AutoWiki**:
Slice's wiki for a repository: pages that each answer **wiki questions**, written by the **harness** or by people, and kept right as pull requests merge.
_Avoid_: Docs, knowledge base

**Wiki question**:
Something a wiki page answers, such as "How do I run the tests?" It is one of Slice's defaults or the user's own.
_Avoid_: Prompt, topic

**Wiki setup**:
The **wiki questions**, instructions, **project notes** and update settings for one repository.
_Avoid_: Wiki config

**Source**:
What a statement on a wiki page rests on: lines of code, a pull request, a commit, a document in the repository or a **project note**.
_Avoid_: Reference, citation

**Baseline**:
The default-branch commit a wiki page was last checked against.

**Page check**:
What an update decides for one wiki page: change it, leave it, or propose to create or archive it.
_Avoid_: Verdict (that is what the rules say about a pull request)

**Proposal**:
A change to the wiki that waits for the user to accept, edit or reject it.
_Avoid_: Suggestion, draft (a draft is the user's own unsaved edit)

**Your page**:
A wiki page whose text a person has edited or restored since it was last handed back. **AutoWiki** only offers **proposals** for it.
_Avoid_: Locked page, manual page

**Managed page**:
Every other wiki page. **AutoWiki** may save changes to it.
_Avoid_: Automatic page, generated page

**Project note**:
Something the code can't say, in a person's words, such as why a choice was made. It counts as a **source**.
_Avoid_: Comment, memory

**Standing instruction**:
A preference in the **wiki setup** that shapes tone, audience or focus across every page. It never turns off source or reason checks and never overwrites **your page**.
_Avoid_: System prompt, custom rule

**Questions for you**:
Questions **AutoWiki** asks a person when a merged pull request leaves an important reason unstated or appears to contradict a **project note**. At most one per pull request and three waiting at a time; an answer becomes a **project note**, and skipping drops it for good.
_Avoid_: Clarification prompt, follow-up
