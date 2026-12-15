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
Slice's sample repository where Git actions change only the example data.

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
