# Guided review and the remaining pages

Slice's review flow follows **K1erans/guided-review**. A read-only checkout is at
`/tmp/claude-1000/-home-krkea--t3-chats-2026-12-09-create-a-gpui-project-called-294824a7/72e85f4e-36e2-4954-b6c3-d064b2de0d7d/scratchpad/gr/repo`.
Start with its `README.md`. The UI lives in `src/web/*.tsx`, `src/viewer/*.tsx` and `src/web/styles.css`.

Read the files for your area before writing anything. Port the structure, the states and the **exact copy** (labels, empty states, helper text) to Rune.
Use the active Slice theme and follow [the design rules](DESIGN.md).
- At most one primary button per screen.
- Use Ctrl where the web app shows ⌘.

## The concept

An agent sorts a diff into **chapters**: the heart of the change first, then its effects, then the glue. The reviewer reads it chapter by chapter, and each chapter puts a short overview next to the real diff.

The reviewer can comment at four levels: on a line, on a range, on a chapter, or on the whole change. Every comment has a severity: Blocking, Should fix (the default) or Nit.

How a chapter is read depends on its door ("read by risk"):
- **Two-way door** chapters are cheap to undo. They show pseudocode and the whiteboard decisions with the code folded, then one multiple-choice check.
- **One-way door** chapters get a call stack, before/after evidence, pseudocode, the code in full, and then 1–2 questions the reviewer answers in their own words. Jev grades those answers with the Typesafe key connected in Settings → Guided review → Connect Jev (`src/jev.rs`, `views/review/deep_read/jev.rs`). The demo guide grades with `mock_grade` instead.
  - Every Jev call asks `jev-1.16.0`, TypeSafe's long-term support release, through `slice_core::rules::jev::MODEL`. The grading thresholds in `src/jev.rs` (`verdict`: miss below 0.4, generic below +0.3 specificity, partial below 0.7) were measured on an older model. Check them against live answers on `jev-1.16.0` before relying on them.
  - The same key also scores the Jev statements of your personal merge rules ([MERGE_APP.md](MERGE_APP.md#jev-statements)).

The **whiteboard** holds the decisions (stated, inferred, default or guess), "look here first", the hardest question, failures, things not verified and any plan deviations. It is a tab of the guide column, so it can sit beside the code. **Defend it** is a quiz on the whiteboard (a dialog).

**Review memory** carries over the last round's comments (code unchanged, moved, code changed, no longer in the diff). They show on the Briefing's "Last review" tab, pinned in the chapter whose files they touch, and on their own line in the diff, each with Still applies / Resolved. Comments on a chapter ("Chapter still here") or on the whole change ("General") come back too, as a chapter comment or a general one. A comment written last time and never sent whose lines have changed since is tagged "Never sent"; when that is all there is, the tab reads "Unsent comments from last time".

A guide written against the reviewer's **plan** (Settings → Guided review → read my plan; the latest Claude Code session on the branch) says so: "Against your plan · Claude Code session, 2 h ago" on the whiteboard, "Against your plan" in the Briefing's facts, and the stated decisions fold as "the decisions you asked for in your plan". With the setting off there is no plan and no "Not what you planned".

A PR can sit in a **stack**, and the stack bar steps through its layers.

Submitting works differently for PRs and local changes:
- **PR:** Approve or Post review opens the submit dialog. It offers Comment, Approve or Request changes, a summary and a suggested decision, then posts or prints.
- **Local changes:** Approve or Send feedback prints the review. The printed done screen offers "Copy review" (Markdown).
- **Which button gets the accent** (the one next action): while chapters are left to read, the card's forward button ("Start reading", "Reviewed & next", …); then, with nothing written, Approve; once there is something to post or send, Post review / Send feedback; after a post inside a stack, the banner's "Next in stack", until something new is written there, when the header's "Post 2 new" takes it back. Disabled buttons stay neutral.

### Posting more than once (follow-ups)

A pull request can be posted to as often as there is something new to say, and no comment ever goes out twice.

- **What was sent is recorded.** Every post adds a `PostedReview { at, action, comments }` to `Review::posted`, with a copy of each comment it sent (line, range, chapter, global) and the decision. This is per pull request, so each layer of a stack has its own log, kept with its guide while you are on another layer.
- **A comment is Unsent, Posted or Edited** (`Review::post_mark`). Posted means it reads here as it does on the pull request. Changing its text or severity makes it Edited; putting it back makes it Posted again. Deleting a posted comment removes it here only (the Delete button says so) and is not something new.
- **The next post sends only `Review::outgoing()`**: comments never sent, and posted ones edited since. An edit goes out as an update to the comment already there (`PostedComment::update`; mocked), not as a second comment. Global comments travel in the summary: post with the summary emptied and they stay unsent.
- **The header's post button** after a post:
  - nothing new: a plain, disabled **Posted ✓** ("Approved ✓" after an approval), tooltip "Nothing new since you posted · 4 min ago", with a **View on GitHub** button beside it. It stays neutral.
  - something new: **Post 2 new**, **Post 1 edited** or **Post 2 new, 1 edited**, enabled, with the accent once the reading is done.
  - **Approve** stays beside it while the posted decision is not an approval. Pressing it is the follow-up that changes the decision (Comment → Approve) even with no new comments. An approval on top of an approval with nothing new is not offered.
- **The submit dialog in follow-up mode** is titled "Post a follow-up review" and opens with "Follow-up review on #1482 · 2 new comments, 1 edited (already-posted comments are not re-sent)" and when the standing review went out ("You commented 4 min ago."). That box takes the suggestion bar's place, so the dialog still fits 960×600; the suggested decision keeps its "Suggested ·" tag in the list. The decision can change: each option says what it does ("Post the new comments. Your decision stays Approve." — a plain Comment never withdraws an approval or a block), and the post button's tooltip says it too ("Changes your decision from Comment to Approve."). The summary starts with only the new global comments, and the line under it counts only what goes out ("1 new inline comment will be posted on its line. … 1 edited comment will update the one already posted."). The button reads "Post follow-up", "Approve PR" or "Request changes".
- **Comment cards** of posted comments carry **✓ Posted**; an edited one carries **Edited since posting**. New ones carry nothing.
- **The stack bar**: a posted layer has the check and the word "Posted". Its count shows only comments still to post, tinted when they wait on a layer that was already posted (a follow-up is due there). "Finish stack" prints only what was never posted, and "Copy review" leaves posted comments out.
- "Posted 4 min ago" is read against the app clock; `dialogs::poll` wakes once a minute while a posted review is open.

## Model and data

- `src/guide.rs` holds every type: `Guide` (with `plan: Option<PlanSource>`), `Section` (with an optional `role` line for a chapter without a door), `Door`, `Whiteboard`, `DeepRead`, the comments, `CarryEntry` (`place`: line, chapter or general; `never_sent`), `Review`, `ReviewStatus`, `StackLayer`, `Submitted`, `PostedReview` / `PostedComment` / `PostMark` / `Unsent` (what is already on the pull request) and `GuideSettings`. Helpers include `Review::suggested_action` (the decision and its counted reason: "2 comments to fix, nothing blocking."), `card_title`, `chapter_misread`, `total_comments`, and for posting `outgoing`, `unsent`, `post_mark`, `last_post` and `record_post`.
- `src/mock_guide.rs` has PR #1482's patch (`pr_1482_files`), its guide, carry-over (`pr_1482_carry_over`, and `pr_1482_unsent` for the never-sent case), stack and `PROGRESS` lines.
- `State::review: Option<Review>` is the open review, and `Route::Review` shows it.
- `State::review_ui: ReviewUi` has one field per submodule. **Keep your view-local state in your own `*Ui` struct**, in your own file.

## Page map: read by risk, one screen at a time

The ready review is a **fixed frame**: the page never scrolls, only the panes inside the card do.

```
┌ review header (52pt): title · progress pips · Approve / Post review · regenerate · Open PR ┐
├ stack bar (when the PR is in a stack)                                                    ┤
├ chapter bar: [02/03 The refunds table is copied, then dropped ▾]  ▪ ━ [━━━] ━ ━ ━ ⚔   J K ‹ › ┤
│ ┌ card ─────────────────────────────────────────────────────────────────────────────────┐ │
│ │ guide column (440pt)            │ work column                                         │ │
│ │ tabs: Chapter · Whiteboard ·    │ act strip / door / "The plan" header                │ │
│ │       Last review               │ the screen's work (scrolls)                         │ │
│ │ (scrolls)                       │ footer: Next … · Prev · forward action              │ │
│ └─────────────────────────────────────────────────────────────────────────────────────────┘ │
```

**Stops and screens** (`frame::stops`, `frame::screens`):

| Stop | Screens | Guide column (left tabs) | Work column |
|---|---|---|---|
| Briefing | 1 | **Briefing** (title, intent, facts, overview, Look here first), Whiteboard, Last review *n*, PR evidence *n*, Global (comments on the whole change) | **The plan**: last review summary, chapters with door, blast radius, screens, act chips, pins and Reviewed ticks; Everything else, Tests, Defend it. Forward: **Start reading** |
| Two-way chapter | 1 | **Chapter** (number, title, Reviewed, door and blast tags, narrative, Shape, files, Pinned to this chapter, Comment on this chapter), Whiteboard, Last review | "What it does" pseudocode, decisions in these files, files folded behind **Read the code anyway**, chapter checks, the "Did you get it?" check. Forward: **Reviewed & next** |
| One-way chapter | 3 acts | same as two-way | ① **Understand**: merge danger, how the code is reached, evidence. ② **Read the code**: the change in short, the code in full with line / range comments. ③ **Explain it**: written prompts graded by Jev. Forward: Read the code → / Explain it → / Reviewed & next |
| Everything else, Tests | 1 each | the card's summary, files and comments | the file cards, with tests grouped at the end |

After the last stop the forward action is **Defend it · n** (opens the quiz). Once every question is answered (or there is no quiz) it is the header's next step instead, **Approve**, **Post review** or **Send feedback**, so the guide never ends in a dead end. Defend it is also in the picker, the plan, the Briefing's Look here first and under the Whiteboard tab.

On a chapter's last screen **Next without ticking** (Skip in one column) sits beside Reviewed & next. On Explain it with questions left blank, the footer says so ("2 of 2 questions unanswered").

**Title or description changed** (`shell_header::older_words_line`): a connected pull request's guide is kept when only its title or description changed since. A muted line under the header says "This guide was written before the title or description changed." Regenerate writes a new guide and the line goes away. Automations take only a guide written from the same title and description. Scene: `review-guide-pr-older-words`.

**Chapter bar** (`frame/bar.rs`): the picker (a rune-kit `Popover`) lists Briefing, each chapter (door tag, reviewed tick, file count), Everything else, Tests and Defend it. One segment tick per screen; a one-way chapter's three ticks are grouped. Prev / next step stops.

**Pins** (`chapters::pins`): decisions nobody stated, plan deviations and pending carry-over comments that touch a chapter's files are listed under "Pinned to this chapter"; pressing one opens the decision on the Whiteboard tab or the comment on its line. A flagged decision also tags its file header ("Guess · Table removal · lines 1–6").

**Primary action** — While chapters remain, highlight the forward button on the card. After the last chapter, highlight Approve or Post review in the header.

**Below 940pt of card width** the card stacks into one column: one tab strip holds the guide's tabs and the work's (the acts stay as tabs), the ticks become a hairline under the chapter bar, the stack bar shows only the PR you are on ("2 of 3", its door tag and count; its arrows step the stack), and the code is always unified (the header's Split is disabled).

### Navigation

| Key | Does |
|---|---|
| J / K or ] / [ | next / previous stop (Briefing → chapters → Everything else → Tests); a chapter reopens on the act it was left on |
| H / L or ← / → | previous / next screen: acts first, then across stops |
| W | toggle the Whiteboard tab beside the work |
| Esc | back one step: close the picker, else close an open composer (its text is kept), else (one column) leave a guide tab for the work, else go to the Briefing. An Esc right after something closed does nothing more |
| Ctrl R | Open the selected PR’s guide, or resume a guide / review local changes outside the inbox |

In the picker: ↑ / ↓ (or J / K) move, Enter opens, Esc or Tab closes.

Letters work with Caps Lock on. Keys route through `app::on_key` → `review::on_key` → `frame::on_key` while the route is Review and no dialog is open; a focused text field, or an open composer on the screen, keeps its letters. "Reviewed & next" ticks the chapter (a misread one-way chapter asks first and does not move) and goes to the next stop. A ref chip anywhere (whiteboard, deep read, checks, pins) goes to the screen holding the code (a one-way chapter's Read the code, or a two-way chapter with its code unfolded), keeps the left tab, and scrolls to the lines.

## Files and owners

| File(s) | What |
|---|---|
| `views/review.rs` | Page frame, status pages, lifecycle (`start`, `poll`, `regenerate`); a ready review draws `frame::view` |
| `views/review/shell_header.rs`, `shell_pages.rs`, `shell_guide.rs` | 52pt review header, stack bar, posted banner; idle / working / error / done pages; small local guides |
| `views/review/frame.rs` (+ `frame/bar.rs`) | The fixed frame: `FrameUi` (stop, act per chapter, left tab), navigation (`go`, `go_stop`, `step_stop`, `step_screen`, `on_key`), the two-column / one-column card, tabs, act strip, footer; the chapter bar, picker and ticks |
| `views/review/briefing.rs` | The Briefing tab and The plan |
| `views/review/chapters.rs` (+ `chapters/*.rs`) | Chapter guide column, pins, two-way work, Read the code, file cards with line / range comments and inline carry-over, Everything else, Tests, chapter checks, chapter and global comments |
| `views/review/deep_read.rs` | One-way acts (`understand`, `explain`), the two-way panel, the check, Jev |
| `views/review/whiteboard.rs` | Whiteboard tab (`column`, `column_footer`), Defend it quiz and misread dialogs, `reveal` |
| `views/review/{dialogs,memory}.rs` | Open PR, Submit, Regenerate dialogs, PR evidence tab; Last review tab (`memory::column`), keep / resolve. `dialogs/posted.rs`: the cards' Posted / Edited marks (`begin_frame`, `card_mark`), "4 min ago", the follow-up sentences; `dialogs::record_post` records a post |
| `views/{settings,welcome,add_repo}.rs` | Settings page (tabs: Account, Git, Guided review, Appearance, Shortcuts), Welcome / sign-in first run, Add repository dialog (Clone / Open local / Create) |
| `views/{stashes,tags,conflicts}.rs` | Stashes page, Tags page, Merge conflicts page |

### Composition contract

- `review::view` draws the header, the stack bar / banner and, for a ready review, `frame::view` (chapter bar and card). It then calls `dialogs::overlays` and `whiteboard::overlays`.
- `frame::view` picks the left tab content (`briefing::left`, `chapters::chapter_left` / `card_left`, `whiteboard::column`, `memory::column`, `dialogs::pr_evidence_column`, `chapters::global_column`) and the work (`briefing::plan`, `deep_read::understand`, `chapters::read_the_code`, `deep_read::explain`, `chapters::two_way_work`, `chapters::files_work`).
- Handlers mutate `s.review.as_mut()` and their own `s.review_ui.<field>`. Each area exposes `pub fn open_*`, `toggle_*` and related functions such as `dialogs::open_submit(s, ReviewAction, tx)`, `dialogs::open_regenerate(s)`, `dialogs::open_pr_dialog(s)`, `whiteboard::open_quiz(s)`, `frame::go(s, Stop, act)`, `frame::show_tab(s, LeftTab)`.
- Scenes land on their screen with `frame::go` / `frame::show_tab`. The frame's own: `review-briefing`, `review-briefing-whiteboard`, `review-briefing-last-review`, `review-picker`, `review-oneway-understand`, `review-oneway-code`, `review-oneway-explain`, `review-twoway`, `review-whiteboard-beside-code`. Review memory: `review-carry-over`, `review-carry-over-resolved`, `review-carry-over-unsent`. A scene with a composer open scrolls it fully into view with `chapters::scene_scroll(s, key, chapters::INTO_VIEW)`.
- **Shared files:**
  - `app.rs` SCENES: add scenes **only under your area's marker comment**, with names prefixed by your area (e.g. `review-generating`, `review-submit-dialog`, `settings-guide`).
  - `state.rs`, `mock.rs`, `guide.rs`, `mock_guide.rs` and `icons.rs` belong to the lead. If you truly need a new domain field or helper, add it in a small, clearly separate edit and mention it in your report. Need an icon? Define a `pub static` in your own file in the same shape as `icons.rs`; the Lucide SVGs are at `https://cdn.jsdelivr.net/npm/lucide-static@0.460.0/icons/<name>.svg`.
  - Tests: put them in a `#[cfg(test)] mod tests` inside your own file. Use the headless runtime the same way `src/tests.rs` does (copy its helpers).

### Entry points

- Open **Collaboration → Pull requests**. The grouped sidebar keeps All,
  Requests, Mine and Pending above the inbox search. Each filter opens the
  same PR workspace.
- In the default **Paired** demo layout, choose **Start guided review** next
  to **Diff**. Wide windows show the guide alongside the full patch. Narrow
  windows keep **Diff** in the reader header. Return to the guide to resume
  the same PR, chapter and step. **Back** returns to the originating view
  when the PR still belongs there.
- **Settings → Appearance → Review layout → Sidebar** adds a Guided review
  source picker under Collaboration. The connected inbox offers the guide
  beside the PR title. **Ctrl+R** opens the selected PR guide in the demo
  and connected inbox. In a local checkout it refreshes the repository.
- **Resume review** counts chapters in the demo and files in a connected
  checkout. Switching PRs preserves the demo chapter and step for this session.
  **Review new changes** opens an updated guide. **Review complete** reopens
  the guide without submitting a verdict.
- In a connected checkout, Guided review steps through actual patches, tracks
  reviewed files and shares inline comments and the review composer with the
  other tabs. The chapter generation and whiteboard described above use demo data.
- The demo reader expands to use the full width. Its tabs return to the same PR.
  Review local work opens the source picker or resumes a local review.
- Review changes and Review branch also open the reader from Changes and Branches.
- Lifecycle in mock: `Fetching` (~1.2 s, PRs only) → `Generating` (`PROGRESS` lines appear every ~0.5 s; "Still thinking… 0:12 since the last step" heartbeat) → `Ready`.
  - On Ready, fill `guide`, `reviewed`, `carry_over`, `stack` (PR #1482 only) and `quiz_answers` from `mock_guide`.
  - Local changes / branch reviews build a smaller guide from `s.changes`. Write it in `review.rs`: two chapters, no stack.
  - A cached guide (reopening the same target) skips straight to Ready, with "cached guide" in the source line.
  - Error state: a scene shows "The guide could not be written" with **Try again**.

## Other pages (the settings and git-pages agents)

- **Settings** (`Route::Settings(tab)`): its own page header ("Settings") with a left tab list and a content column of max ~640pt.
  - Account manages GitHub, Codex and Claude Code connections and the preferred harness. Sign out returns to Welcome.
  - Git includes identity, default branch, clone folder and discard confirmation.
  - Guided review includes model, standing instructions, sample plan context,
    Jev grading (Connect Jev, and a switch to grade written answers) and
    folding generated files.
  - Automatic fetch, force-push confirmation, review effort and test placement
    are visible with a “Coming later” badge and remain disabled.
  - Appearance includes navigation layout, compact file rows, built-in and
    custom themes, diff font size and whitespace.
  - Shortcuts: the table from `app::keys`.
- **Welcome** offers [sign-in and local access](SIGN_IN.md). Choose a repository or try the demo workspace.
- **Add repository** can clone a URL, open a local checkout or create a new repository. Only demo examples simulate cloning.
- **Stashes** (`Route::Stashes`): list (`stash@{n}`, message, branch, age) + detail (files with diffs). Actions: Apply, Pop, Drop (confirm), and "Stash changes" from the Changes page (moves `s.changes` into a new stash).
- **Tags** (`Route::Tags`): list + detail (commit, message, tagger, pushed or not). Actions: Create tag (dialog: name, target commit, message), Push tag, Delete (confirm), Copy name.
- **Conflicts** (`Route::Conflicts`, `s.merge`): a banner "Merging origin/main into kk/…" with a count; per file, each conflict block shows Ours and Theirs with **Use ours / Use theirs / Use both**; Mark resolved; **Continue merge** (use the accent once all conflicts are resolved, then commit the merge and clear `s.merge`) and **Abort merge**. Trigger: a "Simulate conflicting pull" or the toolbar Pull when the branch is behind. Keep the trigger in your own file and expose `conflicts::start(s, tx)`; the lead wires it.
