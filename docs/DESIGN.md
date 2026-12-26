# Slice — frontend design spec

Slice is a Linux desktop git client written in Rust with [Rune](https://github.com/anomalyco/rune)
(GPU UI framework) and its component kit `rune-kit`, pinned to one `dev` rev in `Cargo.toml`.
A local checkout of Rune for reading docs/source/examples is at
`/tmp/claude-1000/-home-krkea--t3-chats-2026-12-09-create-a-gpui-project-called-294824a7/72e85f4e-36e2-4954-b6c3-d064b2de0d7d/scratchpad/rune-src/rune`
(start with `crates/rune/README.md`, `crates/rune-kit/README.md`, `crates/rune-kit/examples/`).
This spec is the "UI mixture" chosen for v1 of the frontend.

## The mixture

| Taken from | What |
|---|---|
| Paper file "Guided Review — Desktop concepts" (00 · Overview) | Structure: three panes "like Mail", GitHub Desktop parity and naming, sizes, type scale, dark grey palette, Geist fonts, radii, button anatomy, "one sync button", "Briefing" overview order, "next action" rule |
| Jade Coast palette | Teal marks the next action and active selection. Use at most one primary button per screen, and none when no action is ready. |
| Linux / Hyprland | No macOS traffic lights. Shortcuts use **Ctrl** where the design shows ⌘ (`actions.rs`). Window is tiled by the compositor, so no custom titlebar |
| Guided review | The demo uses sample chapters. Local and connected reviews use real patches. See [Guided review](GUIDED_REVIEW.md). |

## Workspaces

**Keep approved pages and actions reachable when connecting a real repository.**
Changing the data source should preserve the workflow people learned in the
demo. Keep Review in Changes, Review branch in Branches and the repository
tools in their existing groups. Label previews and explain any required connection.
<!-- 2026-12-13: "YOu should follow the design we have chosen" and "Can you add back the pages / buttons that you removed" -->

First launch follows [GitHub → Providers → Repository](SIGN_IN.md).
Both sign-in steps are optional. Keep the GitHub, ChatGPT, Codex and Claude
marks alongside their labels. Codex uses **Sign in with ChatGPT**.
Connecting a coding tool keeps the Providers step open so users can connect
the other tool and select their preferred provider. Choose individual models
outside onboarding. A harness runs on the repository's host: this computer for
a local repository, the repository host for a remote one. Any AI feature that
reads code follows this rule and never copies the repository's files to this
computer. For a remote repository, **Settings → Account** and the Providers
step show the host's Codex and Claude Code status, for example **On devbox**.
GitHub stays this computer's connection.
The repository picker offers remembered local paths and GitHub repositories
for a connected GitHub account. **Try the demo workspace** opens sample data.
Example clones in the demo run offline. To use a real checkout, choose
**Open a local repository** and enter a trusted checkout path. You can
also type a clone URL or create a new repository in an unused folder. Creation
can add a README, a short ignore template and an SPDX identifier in LICENSE.
Slice makes the initial commit when Git has a configured identity. Otherwise
it leaves the files staged. Recent local paths appear in the picker on restart.
To work in a checkout on another computer, choose **Open a remote repository**
and enter a host from your SSH configuration. Below **Host**, the **Open
remote** tab offers **Open · Clone · Create** as a segmented control. **Open**
takes the checkout's absolute path on the host. **Clone** takes a repository URL
and a folder on the host. **Create** mirrors the local Create tab with a
location on the host. See [Remote repositories](REMOTE.md).
Set `SLICE_OPEN_REPO` to start in a particular checkout.

**Local repository** uses the installed Git client, including configured hooks
and credential helpers. The toolbar refresh button or Ctrl+R reloads changes
made in another tool. Slice refreshes after operations and rejects a write
if the reviewed repository state has changed. Switching back to the demo
restores its drafts. Local commit drafts stay separate by checkout for the
current session.

- **Default to the simpler view and put advanced alternatives in Settings.**
  This keeps routine actions easy to find while supporting different workflows.
  Switching staging views must preserve the Git index and the commit draft.
  <!-- 2026-12-13: "C" in response to both staging modes with checkboxes as the default. -->
  Changes starts in **Checkboxes** mode. Checking a file stages it. Clearing
  it unstages it. A dash marks partial staging. Choose **Staged** or
  **Unstaged** above the diff to inspect each version. The confirmation
  explains which edits a whole-file operation will replace.
- In **Settings → Git → Staging view**, choose **Staged / Unstaged** to
  see both lists. Both modes use the same index. The preference survives
  restart. **Save repository identity** updates only this repository.
- The commit button and Ctrl+Enter commit the staged version. Discard requires
  confirmation. Unstage the target first. Use Git for file/directory swaps
  or non-UTF-8 path names. Binary and large patches have a preview notice.
- History searches up to 500 commits on the checked-out branch. Undo moves
  an unpublished single-parent tip back one commit, preserving the index
  and working files. Publication checks use local tags and fetched refs.
  Fetch first if other clients have published commits.
- Sync uses the tracked remote, then origin or a single configured remote.
  Push confirms the source and destination. Pull only fast-forwards.
  For diverged branches, review the remote-tracking branch in **Branches**
  and explicitly merge. No force push is available.
- The conflicts view supports ordinary text markers. Choose sides, stage each
  resolution and continue the merge or revert. For external resolutions,
  refresh and mark the resolved file. Complex cases may require terminal Git.
- More tools contains stashes and tags. Stash includes untracked files.
  Apply and pop restore the index. The newest three stashes have file previews.
  Tag publication status is unknown offline.

**Pull requests → Connect GitHub** opens a separate inbox for a GitHub.com
checkout. Connecting is optional. GitHub credentials stay with Git and the
GitHub CLI. **Create PR** in the inbox or branch briefing opens the connection
dialog first. After connecting, review the title, description and base branch
before submitting. **Open demo inbox** switches to the sample workspace.

**Review** in Changes walks through real staged and unstaged patches. **Review
branch** uses the changes since the branch split from its base, with an
upstream comparison or the latest commit when no default branch is available.
The header identifies the source. Select **Change source** to pick another.
The optional Guided review shortcut opens the picker directly. The demo keeps
its generated example chapters. The connected inbox retains its real patch
walkthrough. In local repositories Ctrl+Enter commits only in Changes.

**Keep planned features discoverable.** Give unfinished pages a labelled
placeholder and show unavailable settings disabled with a **Coming later**
badge. People can find planned controls and see what works today.
<!-- 2026-12-13: "Add these back please" about the API Bot page and inactive settings. -->

**More tools** includes AutoWiki and API Bot. AutoWiki also stands under
Collaboration while the open repository's GitHub inbox is connected. Each repository has its own
AutoWiki pages and drafts, saved on this device. They come back when Slice
reopens. **API Bot** (`Route::ApiBot`, see [API Bot spec](API_BOT.md)) is a three-pane view
(**Alerts | APIs | Org**) for tracking external API breaking changes, deprecations, verified call
sites, and org-wide blast radius, paired with **Settings → API Bot App** for the optional 24/7
self-hosted `slice-api` server App. **Auto-merge** shows the live merge queue while a
GitHub inbox is connected. With a local repository open it previews rules
against sample pull requests, and updating the preview never merges a PR.
**Demo PR** switches to the demo workspace to open a sample review.
The mock interactions below describe the demo workspace.

## Window layout (1440×900 reference, min 960×600)

```
┌──────────┬──────────────────────────────────────────────┐
│ Sidebar  │ Toolbar 52px (border-bottom)                 │
│ 220px    ├────────────────┬─────────────────────────────┤
│ surface  │ Middle list    │ Detail                      │
│ border-r │ 320px, pane,   │ flex, bg                    │
│          │ border-r       │                             │
└──────────┴────────────────┴─────────────────────────────┘
```

- The diagram shows the default Sidebar layout. Settings → Appearance also offers
  a 58pt Icon rail and 56pt Top tabs. Narrow windows use icons in the tab strip.
- On macOS the window has no titlebar band. The traffic lights sit in the 52pt
  header row and the top-left header pads past them, as in the Mac build of Winograd.
  The sidebar header uses an 18pt logo with the name in ROW_TITLE so both fit after
  the lights. The icon rail widens to hold the lights in its header. Header bands move
  the window. Linux keeps its native frame.
<!-- 2026-12-14: "remove this I dont like this bar … by making the logos and text smaller" -->
- Ctrl+\ temporarily hides or shows navigation. The palette button opens Appearance.
- Workspace layout, review layout and file density persist in the Slice config directory in `layout`.
  Clone folder, default branch, diff font size, whitespace preference and automatic background fetch persist in `settings.json`.
  The scenes `layout-sidebar`, `layout-rail`, `layout-tabs` and `changes-compact`
  preview these options. The toolbar spans the list and detail only.
- **Fit every page to the window from 960×600 up.** `app::view` mounts each page
  at `min_w(0)`, so long content such as a diff line scrolls inside its own
  viewport instead of widening the page. Rows without flexible content give way
  first: the top-tab repository picker shrinks to 132pt, and compact Review drops
  its chapter pips. Check new scenes with `--tree` at 960x600, using `--chrome` and
  all three layouts. No element should end past the window edge.
  <!-- 2026-12-14: "the UI doesnt fit" (split diff in History on a MacBook) and "You need to make the screen responsive" -->

## Tokens

`src/theme.rs`: `theme::kit()` returns the rune-kit `Kit` seeded with Slice's colours
(use it for every rune-kit component), `theme::colors()` the exact design colours,
`theme::size::*` layout constants, `theme::ty::*` the type scale as `TextStyle`s.
Colours are **themeable**: `theme::presets()` are built in (Slice Dark is the stock
theme, plus Slice Light, Midnight, Forest, Sand, High Contrast), and people make their
own in Settings → Appearance (`views/settings/theme.rs`), saved as text files in
`~/.config/slice/themes/` (`theme::store`). `app::view` applies the chosen theme each
frame, so read colours through `colors()` / `kit()` / `code()` every time; never cache
them (caches of derived colours key on `theme::generation()`).
Never hard-code colours in views.
The default themes retain the Jade Coast colours. Slice Dark pairs deep blue
surfaces with bright teal (`#21C4BE`) and dark lettering. Slice Light uses pale
blue surfaces and deep teal (`#006870`) with white lettering. Tint the active
destination with the primary colour. Use sunset gold for warnings and coral
for errors and deletions. Keep additions green.
`theme::build_kit` pins every rune-kit tone a page shows to these roles, so no
kit-derived colour reaches the screen. Neutral buttons sit on `raised`. Checked
checkboxes use ink like switches, and an off switch keeps a `border_strong` track.
Callouts, badges, field errors and progress take the gold, coral and green roles.
The exact interface and syntax palettes live in `src/theme.rs`.

Radii 4 / 6 / 8. Fonts "Geist" / "Geist Mono" (bundled; `Family::Sans` / `Family::Mono`).

Type scale (`theme::ty`): TITLE 20/28 600 · ROW_TITLE 15/22 600 · BODY 14/22
(fg_muted) · LABEL 13/20 (LABEL_MEDIUM 500 when active) · COUNT 12/17 tnum ·
EYEBROW 11/16 500 UPPERCASE · META 11/16 fg_muted · MONO 12/22 (SHAs, paths, code).
Use mono only for refs and code: SHAs, paths, line refs, chapter and PR numbers.
Set meta words and counts in sans.

### App icon

Use Apricot for light themes and Blue Hour for dark themes. The in-app mark
follows the active palette, including custom themes. On macOS the running Dock
icon follows system appearance. Finder uses the static Apricot bundle icon.
Linux windows request the saved theme's icon at launch. Some desktops use the
launcher icon instead.

`assets/icons/slice.svg` contains both designs and selects one with
`prefers-color-scheme`. To refresh the PNGs for Rune and macOS packaging, run
these commands from the project root in Bash with librsvg installed.

```bash
rsvg-convert assets/icons/slice.svg -o assets/icons/slice.png
rsvg-convert -s <(echo '#apricot { display: none !important } #blue-hour { display: inline !important }') \
  assets/icons/slice.svg -o assets/icons/slice-dark.png
```

## Building blocks

- **rune-kit first** (built with `&theme::kit()`): `Button` (variants, sizes,
  `.shortcut(..)`), `IconButton`, `Checkbox`, `SegmentedControl`, `TextInput` /
  `TextArea` (state is a `rune::TextEdit` in your `*Ui` struct), `Field`, `Badge`,
  `Keybind`, `Popover`, `Select`, `Combobox`/`PopupList`, `Menu`/`context_menu`,
  `Dialog`, `Tooltip`, `Toast`/`ToastRegion`, `Collapsible`, `Spinner`, `Divider`,
  `shell::SidebarRow`/`Sidebar`, `diff::{parse, DiffState, DiffView}` (unified +
  split). Overlays take `.build(&k, layer)` and push into the `layer` vec your
  `view` receives (mounted at the root by `rune_kit::root`).
- **Slice atoms** in `src/ui.rs`: `icon(&icons::X, color)`, `eyebrow`, `count`,
  `avatar`, `unread_badge`, `unread_dot`, `meta_dot` (the one 3pt separator in
  meta lines). Middle lists use `list_header`, `list_body` and `list_row` (or
  `list_option` without Return activation), so rows line up on every page.
- **Icons**: `src/icons.rs` (Lucide line icons as `rune::Icon` statics, e.g.
  `icons::GIT_BRANCH`). Rune-kit also has `rune_kit::glyphs::*`.
- Use `ui::primary_when_actionable` or `theme::primary_kit` for the next action.

## Areas and what they show

### Navigation

- **Group secondary repository tools under More tools** to keep the sidebar
  short. Leave Changes, History, Branches and any active Conflicts visible.
  More tools expands to Stashes, Tags, AutoWiki and API Bot.
  <!-- 2026-12-13: "I feel llike hte left sidebar is a bit too full" and "I like grouped better" -->
  Collaboration keeps Pull requests and Auto-merge visible. With a connected inbox
  it adds Automations, and AutoWiki after it when that inbox is the open
  repository's, because the wiki updates after merges. All, Requests,
  Mine and Pending filter the PR list above search. The sidebar count shows
  review requests and uses the accent when a request is unread.
  The icon rail and icon-only tabs mark unread with a small accent dot, so only the
  open page's icon is tinted. Collapsed More tools takes the active tint while one
  of its pages is open.
- The icon rail and top tabs keep their individual destinations. The connected
  inbox and the hidden-sidebar layout show collaboration filters across the top.
- The repository picker (Ctrl+T) supports filtering and adding repositories.
- Pull requests shows all open PRs. Review requests (Ctrl+3) shows direct
  requests and My pull requests (Ctrl+4) shows your work. Pending reviews
  lists PRs with unpublished inline comments. Ctrl+R opens the selected guide
  in the demo PR workspace and connected inbox. In a local checkout it refreshes Git.
- Review local work opens the demo source picker or resumes a local review.

### Toolbar (52px, border-bottom, spans list + detail)
- The current page title sits beside the checkout switcher. Ctrl+B opens
  the searchable Branches page for inspecting a branch before checkout.
- Middle/right: Split | Unified segmented toggle when the current view shows a
  diff (Changes, History, PR files) — bound to `state.diff_mode` (Ctrl+⇧+D).
- Right: the ONE sync button driven by `state.sync_state()`:
  Idle "Fetch origin" (last fetch time in the tooltip), Ahead "Push origin ↑n",
  Behind "Pull origin ↓n", Unpublished "Publish branch", InProgress spinner-ish
  label ("Pushing…"). The sync button uses the primary colour only
  when it is the next action (Ahead/Behind/Unpublished AND no uncommitted
  included changes). Mock ops mutate state (push → ahead 0, commits.unpushed =
  false; pull → behind 0 and prepend fake commits; fetch → last_fetched "just
  now", sometimes reveals behind 1). Ctrl+P / Ctrl+⇧+P / Ctrl+⇧+T.
- **Fetch automatically** (Settings → Git, off by default) fetches the open
  repository's remote in the background every 5 minutes while the window is
  visible, pausing while hidden and retrying with backoff (30 s, 1 min, 2 min,
  5 min) when offline without error toasts. Manual fetch (`Ctrl+⇧+T` and the
  sync button) always stays available. Beside the sync button, a muted
  **Fetched …** label (or gold clickable **Fetch failed · retrying** to retry
  now) shows the last result; Settings → Git shows the same status in its helper
  text. Scenes: `toolbar-fetch-ok`, `toolbar-fetch-failed`.
- Overlays module also renders toasts (bottom-centre stack, raised bg,
  border, radius 8, shadow; error = danger icon) from `state.toasts`.

### Changes (Route::Changes)
- The file list has a select-all checkbox, density toggle, Review and Stash.
  Detailed rows show the file name, directory and line counts. Compact rows
  show the path on one line. Both have individual inclusion checkboxes and
  a menu for discarding changes, copying the path or ignoring the file.
- The commit box shows the branch and totals for included files. Enter a
  summary and optional description. The button names the number of files.
  Clicking it or pressing Ctrl+Enter creates a mock commit from the
  included files (unpushed=true), removes them from `changes`, bumps
  `branch.ahead`, clears inputs, toast "Committed 3 files".
  Keep the button neutral until a commit is ready.
- Detail: file diff via `diff::DiffView` (owned here: unified AND split modes,
  line numbers, +/- tints, hunk headers, fixed file header with path,
  +adds/−dels counts, mono 12/22). Empty state when no changes: "No local
  changes" with a hint to switch branch or fetch.

### History (Route::History)
**List commits as dense rows. Focus an open commit on its diff.** The rows let
you pick a commit at a glance. An open commit hides navigation, so on a laptop
the diff gets nearly the whole window.
<!-- 2026-12-14: "Dont like the initial cards and the Ui should focus on the diff so the sidebar should go?" then "I like this one" about the v2 HTML mockup -->
- List: the search field and a **Not pushed** toggle sit in a 44pt header row.
  Search matches summary, author, SHA and file path. Each 52pt row shows an
  avatar and a summary with ↑, PR and tag markers. Below the summary is
  "author · age — first message line". Aligned columns follow for
  `+adds −dels` with the six-block bar, the file count and the short SHA. Markers
  stay neutral because teal marks only the next action. Local repositories
  read row stats in the background with `git show --numstat`, in batches of 100,
  cached by SHA. The read never blocks Git operations.
- Return or a click opens a row. Up/Down in the search field moves the
  highlight and Return opens it. Arrow keys move between rows.
- Open commit: navigation hides (`history_ui.navigation`, Ctrl+\ shows it
  without changing the global setting). The toolbar holds **History** (Esc),
  the title (truncated, full text on hover), the short SHA, "n of m", newer /
  older (K / J), Split / Unified and sync. A slim strip holds author, age, push
  state, tags and the full SHA with copy. **Undo commit** (unpushed tip only)
  and **Revert** (confirmation) sit on the right. The message below is clamped
  to two lines with **More**. A 220pt changed-files list sits beside the diffs
  when a commit touches more than one file. Selecting a file scrolls to its
  diff.
- Branches, Tags and a completed merge open their commit this way. With
  navigation shown over a commit, selecting History returns to the list.
- Scenes: `history`, `history-search`, `history-file-search`,
  `history-unpushed-only`, `history-no-results`, `history-unpushed`,
  `history-pushed`, `history-split`, `history-many-files`,
  `history-revert-dialog`.

### Branch overview (Route::Branch(i)) — "Your branch" / "The Briefing"
- Filter branches by name and select one to inspect its status, recent commits,
  linked PR and comparison with main. Selecting a row leaves checkout unchanged.
- The plus button or Ctrl+Shift+N opens the new branch field. Enter creates
  from the current branch and checks out the new branch. Esc cancels.
- The overview offers checkout for another branch or the next action for the
  current one. When the overview offers push, pull or publish, the toolbar
  omits the duplicate. Review branch starts a guide for the checked-out branch.
- Recent commits link to History when available. The menu holds Rename,
  Delete and Merge. Details shows upstream, creation and tracking information.

### Pull requests (Route::PullRequests(filter))

- **Keep all PR review methods in one workspace.** Conversation, Diff, Guided
  review and Review tools share the selected PR. Switching methods should
  preserve review progress because these are different ways to review the same change.
  <!-- 2026-12-13: "merge Guided review and PRs because they are the same things in different formats" -->
- **Keep the regular Diff accessible throughout guided PR review.** Reviewers
  can inspect the split or unified patch at any point without losing their place.
  <!-- 2026-12-13: "can we have guided review and see a regular diff?" -->
  Settings → Appearance → Review layout offers three demo options.
  **Paired** puts Guided review next to Diff and opens the PR guide alongside
  the full diff, with the current chapter's files first. Switch to **Chapter
  steps** for individual exercises. Both views keep your place when you
  return from the regular Diff tab. **Sidebar** adds a source picker under
  Collaboration for PRs, local changes and the current branch.
  **Side by side** extends the split view to local and branch guides too.
  Narrow windows use the single-column guide with Diff in the header.
- The guide button shows progress as **Resume review**, flags **Review new changes**
  after an update and lets you reopen a completed guide with **Review complete**.
- Demo guides use the chapter reader. The connected guide walks through GitHub
  patches one file at a time. The file navigator groups files by folder,
  searches paths and can hide reviewed files. Unchanged files keep their
  reviewed marks when new commits arrive.
- **Give repository-wide automation a dedicated overview with visible blockers.**
  People need to see what is waiting and why, even when their inbox is filtered.
  **Collaboration → Auto-merge** lists every open PR and draft, independent of
  inbox search or filters. A connected repository gets the live queue (below);
  the demo and local checkouts show a labelled preview.
  <!-- 2026-12-13: "I want a dedicated Auto-merge tab where I can see every PR and what’s blocking it." -->
  Filter by Ready, Blocked or Drafts. Each blocked PR lists its unmet
  requirements. Expand a row for the full checks or use Open PR to review it.
  In the demo, with auto-merge off, the queue previews the rules without merging anything.
- **The live queue** reads `.github/slice-merge.yml` and
  `.github/slice-review.yml` and judges each PR with
  the shared rules: Ready, Waiting, Blocked or No rule, with a tab for each
  (No rule only when a PR has none). Your personal rules add steps you see
  before you merge; they never change the status.
  A row shows its first reason and the rule; expanded, every reason in order.
  **Merge** shows for Ask me rules, disabled with its reason until Ready, and
  while another merge runs. It checks the PR again, then merges (Checking…,
  Merging…, Merged, or why not). Automatic rules say the merge App merges them.
  A "Not merged: …" note clears once the row's head or verdict changes.
  A missing, broken or unreadable rules file says so above the list. A broken
  or unreadable review settings file blocks every shared verdict with its line.
  When Slice can't read every review, comment, label or check on the head,
  the row waits with "Slice couldn't read every …" and **Merge** stays off.
  A shared Ask me rule's Jev statement waits with "Checked by the merge App"
  until the App's `Slice merge` run reports scores for the current head.
- **A personal Jev step** (`auto_merge/live.rs` `jev_step`, keys
  `queue/jev/<n>/<rule>/…`) lists each statement under the step, indented 24
  pt: a spinner and "“…”: Slice is asking Jev" while it runs; a green check
  with the deciding chunk ("lowest chunk src/lib.rs:1-40 scored 0.82, needs
  0.7" or "highest chunk … must be at most 0.3"); a coral cross with the
  reason when it fails; a gold history icon with why it waits. Under them a
  small **Re-run** (REFRESH_CW, off while a job runs) asks again for the
  latest head without the cache; after a run that failed partway it keeps the
  scores that run got. Without a Jev key the line reads "Connect Jev
  in Settings to score this" and an underlined link **Connect Jev in
  Settings** opens Settings → Guided review in place of Re-run; a refused key
  shows **Connect Jev again in Settings** beside Re-run. Scenes:
  `auto-merge-live-jev-*` (running, scored, no-key, refused).
- **The merge App line** sits under the queue's description
  (`views/pull_requests/auto_merge/app.rs`, keys `queue/app/…`). An icon and
  `Status::sentence` in muted text: green check when `Status::healthy`
  ("Merge App: running on devbox, last poll 12 s ago."), gold alert when it
  isn't running, its last poll failed or is stale, or it stops at logout, coral
  alert with the read's error. The sentence never mentions a pause: the banner
  below states it. While the first read runs: "Merge App on devbox: reading its
  status". The sentence has its own line, with **History** (Neutral while its
  panel is open) at its right end. Under it, lined up with the sentence, a row
  of two groups that wrap as wholes on a narrow window or beside the History
  panel (key `queue/app/controls`): first `merge_app::version_line` in META
  ("App build 413, same as Slice"), gold when `merge_app::outdated`, then a
  Ghost **Upgrade** (tooltip names the build Slice carries and the host), or
  "Upgrading the App" in muted META while it runs; then a **Keep updating
  branches** label and small switch (off at start, one per App and shared with
  that App's row in Settings; the label toggles it too) whenever a pause button
  shows, and Ghost **Pause this repository** and
  **Pause everything** (hidden while their pause holds; disabled with "A pause
  or resume is on its way." while one is sent, with a muted "Pausing
  everything" note; disabled with "Connect GitHub first: the merge App records
  who paused or resumed it." without a GitHub login, as is the banner's
  **Resume**). A failed upgrade or send shows in coral under the line. With no App for the repository's
  owner the line reads "No merge App runs for acme, so automatic rules don't
  merge yet." with a Ghost **Set up merge App** that opens Settings → Merge
  App. The line refreshes when the page opens and with every inbox refresh
  while it shows.
- **The paused banner** is a warning Callout above the queue's other callouts:
  "Auto-merge is paused for acme/slice" or "… for every repository", then
  "kk paused it 5 min ago." on the server's clock, then "The merge App doesn't
  merge or update branches until someone resumes it." or, for a pause that
  keeps updating branches, "… doesn't merge until someone resumes it, but it
  still brings branches up to date.", with **Resume** or **Resume
  everything**. A pause of everything hides the repository's own banner and
  gives the title, who and **Resume everything**; the branch-update sentence
  follows the pause the App obeys here (`Pause::for_repo`), so a repository
  paused without branch updates under a pause of everything with them says it
  doesn't update branches.
- **History** opens a 340 pt panel right of the queue (pane fill, left border,
  52 pt header with a close button). It reads the App's decision log for the
  repository over SSH and lists at most 200 entries, newest first: an icon,
  one sentence ("Merged #1490 (squash).", "kk paused this repository.",
  "GitHub refused to merge #1471: …"), then a meta line with the age, rule and
  short head. A merge lists the conditions its rule met between the two, one
  META line each after a small green check (keys `queue/log/<i>/met/<j>`), the
  same lines as the App's comment on the PR. Loading, failed (coral) and empty
  states are static text. Filter tabs keep the panel open. Scenes:
  `auto-merge-live-app-*` (running, stopped, paused, paused-updating, none,
  log, upgrade, upgrading).
- **Set up auto-merge** in the queue and **Merge rules** in the inbox open
  the same editor for all current and future PRs. Enabling the policy
  simulates merging eligible PRs immediately. Drafts wait until ready for
  review. Squash is the initial method. Both review scores are sample values on a five-point scale. Two-way
  doors, both score minimums and human approval start enabled. Changed lines
  and file review progress are optional. All selected conditions must pass.
- **Custom criteria** accepts shared plain-text rules. Set each PR’s own
  simulated result to Waiting, Pass or Fail. Editing the rule resets its
  results for every PR. Changes stay in the current demo session.
  The simulation updates only the sample PRs and
  is unavailable in a connected GitHub checkout.
- Add to review queues inline comments. Pending reviews shows the drafts and
  links back to each file. Finish review previews comments and submits them
  together with the verdict and summary. Changed patches flag outdated drafts
  and block submission until those comments are removed or reselected.
- Connected reviews save their unsent work locally in the Slice configuration
  directory, per account, repository and PR: queued comments, file marks, the
  review summary and verdict, an open line comment or suggestion, the
  conversation comment and thread replies. Text is saved a second after typing
  stops, on PR switch, on disconnect and on quit. A queued comment keeps the
  lines it was written on and shows them under **Written on** once a push makes
  it outdated. A restored line comment whose lines changed comes back as text
  with **Select the lines again**. Demo reviews stay in memory.
- **Suggest edit** works on live PRs too, on new-side lines of the patch. An
  empty replacement suggests deleting the lines. A **Preview** under the comment
  shows the replacement or deletion before it is queued or posted, and it posts
  as a GitHub suggestion (the fence grows past any backticks in the code).
- To connect, install Git and GitHub CLI with support for `gh api --slurp`
  and `gh api graphql`,
  run `gh auth login` and enter the path to a trusted checkout. The origin
  must use GitHub.com HTTPS or SSH. Git pushes use Git’s configured credentials.
  The live header identifies the active GitHub login, repository and folder.
- Search the current list by title, author or PR number. Refresh reloads
  the checkout, PRs and selected conversation. Typing `#N`, `N` or a
  github.com PR URL for this repository offers **Open #N** when the PR isn't
  listed; it opens in any state. A URL for another repository says which
  repository it belongs to. Closed and merged PRs open read-only: the header
  shows the Closed or Merged pill and every write action is hidden, while
  threads and Files stay readable.
- **Show what blocks a merge before anyone presses Merge.** Live rows and the
  header show the head commit's checks: passed, failed, pending, or a neutral
  **No checks reported**. A readiness strip under the detail tabs gives
  GitHub's verdict in one line with the review decision, unresolved threads and
  a checks summary that opens each check in place. A failed check links to its
  log on GitHub. A blocked strip shows only the verdict and the checks summary,
  so it fits one line. Merge follows GitHub's merge state: teal only when GitHub
  says ready and no review control is the next action (one teal button per
  screen), enabled with a gold warning when
  only an optional check failed, and otherwise disabled with the reason as its
  tooltip (missing approval, requested changes, unresolved threads, a required
  check, **Behind main**, **Conflicts with main**, **Draft, mark ready first**,
  **Checking…**).
- While Pull requests shows, the connected inbox re-reads the open list and the
  selected PR every 60 seconds on a worker thread. On other pages it keeps
  refreshing on the same schedule while the connected repository has an
  enabled automation, so rules see new pushes and review requests. While the
  window is hidden (minimised, on another workspace or fully covered, where the
  system reports it) and no automation is enabled, the refresh pauses, except the
  small check that keeps the open repository's wiki current; if one is
  due when the window shows again, it runs straight away. A refresh never shows
  progress or moves the selection, tab, scroll or drafts, and never changes the
  head under an open confirmation. A push that leaves an open line comment's
  lines alone keeps the composer; one that changes them keeps the text and
  suggestion and asks to select the lines again. A failed refresh shows a muted **Last
  updated N min ago** beside Refresh until a later read succeeds. When a PR
  opens while GitHub is still working out whether it can merge, its merge state
  and checks are read once more after about 2 seconds.
- **Review threads** group inline discussion in Conversation, in time order
  with the timeline's comments and review verdicts. Open threads show the code
  lines, the comments, Resolve and a Reply box that posts at once. Resolved and
  outdated threads collapse to one row that expands in place, with Reopen or
  Resolve; consecutive collapsed rows share one card. Review verdicts carry an
  **Approved**, **Changes requested** or **Review dismissed** tag, and live ages
  read relative ("20 min ago"). A thread's `path:line` opens that line in Files. **All · Unresolved**
  and **Hide bots** filter the list and are saved per repository; bot authors
  carry a **bot** tag.
- The live header offers **Open on GitHub**, which opens the PR's https URL in
  the browser, and **Check out branch**, which runs where the repository's Git
  runs. A same-repository PR uses its head branch, fast-forwarding a local copy
  that is behind; a fork PR uses `pr/<N>`. With uncommitted changes a
  confirmation names the count first. Nothing is stashed, reset or forced, a
  diverged local branch stops the checkout, and Git's refusal shows in the
  error strip.
- Approve, Request changes and Comment submit reviews on other authors’ PRs.
  The conversation composer and diff line selections can post comments.
  Close PR keeps the branch. Merge PR offers enabled merge methods and
  requires the reviewed head commit. GitHub enforces repository protections.
- Push changes sends the displayed local branch’s committed changes to the same
  branch on origin without forcing. Create PR uses that pushed branch, a title,
  a description and an editable base. Push, close and merge require confirmation.
- Live operations run on worker threads. GitHub request bodies go over stdin.
  Demo actions never call GitHub. The connected inbox has no mock sync actions.

### Automations (Route::Automations)

Per-repository rules for the connected inbox: **When** one event, **If** every
condition holds, **Then** actions run in order (Guided review, AI review, Send
findings, Publish door status). Each rule runs at most once per pull request
and head commit. Code: `views/pull_requests/automations.rs` (+ `editor`,
`preview`, `conditions`, `actions`, `log`, `describe` submodules); the engine
lives in `src/automations/`. Keys are `automations/…`.
- Entry points: the **Automations** tab in the Collaboration row and the
  sidebar item under Collaboration, both shown only while a GitHub inbox is
  connected. Without one the page shows **Connect the pull request inbox**
  with **Open pull requests**.
- The page lists the rules, each with an on / off switch, a one-line summary,
  Edit and Delete… (confirm). **New automation** opens the editor; with no
  rules an empty state says what an automation does. The run log follows,
  then **Sensitive paths on this device**, the globs that make a change Full
  risk (Save paths, Reset to defaults). They apply to your personal rules,
  Automations and AI review while the repository has no
  `.github/slice-review.yml`; shared rules use Slice's built-in list, as the
  merge App does. With the file, the hint says "Not in use" and names the
  file. With a broken file, it says everything uses the built-in list until
  the file is fixed.
- The editor is a dialog: a live preview on the left runs the draft's
  conditions against every open PR in the inbox and shows what matched, why one
  doesn't, or what it waits for (a guide's doors, changed files). The rule sits
  on the right: name, When, If (one row per condition, Add condition menu),
  Then (actions with their own engine or connector, move up, down or remove,
  Add action).
  A rule that can't be saved keeps the dialog open with the reason. A
  condition the rule's kind can't hold says so under the rule for as long as
  it stays.
- The run log shows each action a rule started, newest first: when, the rule,
  the PR and commit, the conditions it matched and how it ended (Queued,
  Running, Done, Failed, Cancelled, Skipped).
- **Merge rules** sit above the automations: the shared file's rules, then
  your personal ones (this device, Ask me only, steps before your own Merge
  click). The same editor holds a merge rule: mode, method, approvals, the
  locked floor and the If conditions, with merge-only kinds (bot score, Jev,
  doors, checks, files reviewed). A door condition with no automation posting
  door statuses shows a gold callout. Saving a shared rule opens a dialog with
  the whole file's diff, then commits it or opens a PR on a protected branch.
- The Jev row holds the statement, then a choice of **should be true** or
  **should be false**, then the number beside it. A new statement starts at
  0.7 when it should be true and 0.3 when it should be false (`at_least` and
  `at_most` in the file).
- When the file changed on GitHub since the editor opened, the save dialog
  shows a warning callout "The file changed since you started editing" with
  **Reload** (key `automations/merge/save/conflict[/reload]`), and Confirm is
  off. Nothing is written. Reload in a merge rule keeps the rule's edits on
  the newest file, and the next save shows the new diff. Reload in the review
  settings editor drops the edits and shows the newest file. **Create file…**
  is refused when the file now exists.
- The bot score row holds **From** and **At least** only. When the settings in
  force have no template for that bot, a gold line under the row says "No
  template for <login> in .github/slice-review.yml. This rule stays Blocked
  until one is added."; the same words are a gold callout in the save dialog
  and end the personal save toast. A broken settings file says "Slice can’t
  read .github/slice-review.yml, so this rule stays Blocked until the file is
  fixed." instead; before the file is read the row says nothing.
- **Share this rule** (Neutral, small, GIT_MERGE icon, key
  `automations/merge/share`) sits on the Saved line of a saved personal merge
  rule's editor, with a muted note under it. Disabled, the note and the
  tooltip give the reason: unsaved changes, personal-only conditions, shared
  rules loading, unread or broken, or a shared rule of the same name. It
  opens the shared save dialog titled "Share “X” with the repository". A
  commit removes the personal rule. A PR marks it: the list row and the
  editor say "Sharing in pull request #n" with a Ghost **Open #n** (keys
  `automations/merge/personal/<i>/sharing[/open]`), until the default branch's
  file holds the rule or the PR closes unmerged. While marked, the editor's
  **Save merge rule** is off and the footer says "Being shared in pull
  request #n. Change it there, or here once it merges." (key
  `automations/editor/locked`); Delete stays and clears the mark.
- **Review settings** sits between Merge rules and the automations
  (`automations/review.rs`, keys `automations/review/…`). A card shows the
  file as read: **Sensitive paths** and **Jev skips** as mono globs, **Review
  bots** as login over its mono template, with **Edit** (Neutral). Without the
  file: a notice row "This repository has no review settings file yet" saying
  shared rules and the merge App use Slice's built-in sensitive paths while
  your personal rules, Automations and AI review use this device's, with
  **Create the file**, which starts from the device's list. A broken file: a danger callout with the line
  and **Open the file on GitHub**, and no editing; it says Automations and the
  review tools meanwhile use Slice's built-in sensitive paths. A failed read: a warning
  callout. While reading: a muted row.
- The review settings editor replaces the card in place: two glob text areas
  (one glob per line) and a row per bot (login, **Find**, remove) with the
  live template test on recent posts under it, **Add bot**, then a footer with
  the error or a muted note, Ghost **Cancel** and **Save…** (**Create file…**
  for a new file). Input is tidied first: lines trimmed, blanks dropped,
  duplicates once. A blank login, a missing template, a template that
  slice-core's settings parser refuses, or a bot listed twice keeps the editor
  open with the reason ("The template won't work: <why>."). The live template
  test shows, per PR, the score from the newest post the template matches,
  and "no match" only when no post matches. Saving uses the merge rules' save dialog on
  `.github/slice-review.yml`; a PR shows "Your change is in pull request #n"
  with **Open #n**.
- Scenes: `automations`, `automations-editor`, `automations-empty`,
  `automations-merge-*` (list, editor, warning, save, conflict, bot-template,
  bot-template-broken, share, share-personal-only, share-broken, share-taken,
  share-save, sharing, sharing-editor),
  `automations-review-*` (and `automations-review` itself: missing, broken,
  editor, save, conflict), `automations-conditions-*` (all, review, bot-score), and the
  queue's `auto-merge-live-*` (mix, no-rules, broken). Snap the review editor
  scenes at 1440×1500: they sit below the fold at 900.

### Settings → Merge App (SettingsTab::MergeApp)

Sets up, lists, pauses and removes the self-hosted merge App
([MERGE_APP.md](MERGE_APP.md)). Code: `views/settings/merge_app.rs`; it draws
`State.merge_apps` and calls its methods, SSH stays in the model. Keys are
`settings/merge-app/…`.
- Two groups. **Your merge Apps**: one row per App this Slice set up, with its
  name, then "owner · on host" in meta, then `Status::sentence` (muted; gold
  unless `Status::healthy`; coral for a failed read; "Reading its status on
  devbox…" while the first read runs). The meta row ends with
  `merge_app::version_line`, gold when `merge_app::outdated`. A gold line
  "Everything is paused by kk · 5 min ago" when it is, plus " · still updating
  branches" for such a pause: the only place the row states the pause. Small
  buttons: **Upgrade to build 413** (Neutral, first, only when the versions
  differ; "Upgrading…" while it runs; off while any upgrade or a setup runs),
  or in its place **Finish install** when the versions match but the read
  service isn't running, such as after closing an unfinished setup (it
  upgrades in place; "Finishing…" while it runs),
  **Pause everything** / **Resume everything** ("Pausing…" / "Resuming…"
  while sent) with the **Keep updating branches** switch beside it while
  nothing is paused (one switch per App), then on a line of their own, from
  the left like the buttons above them on every row, **Install on
  repositories** and **Set up again** (key `…/actions` for both lines). Set up again
  and **Create on GitHub** are off while an upgrade runs, with a tooltip. A failed
  upgrade shows its error as a coral line. A live row whose status read
  failed also gets the Danger **Stop and remove from server…** below, with the
  same confirmation, and a failed removal shows its error as a coral line.
  Without a GitHub login a
  muted line under the list says "Connect GitHub to pause or resume from here:
  the App records who did it." and the pause buttons are off. No Apps: "No
  merge App yet. Set one up below." When `merge-apps.json` can't be read, one
  gold line under the list says so and where Slice keeps it.
- **A replaced App** (Set up again made a new App for its owner) keeps its
  row: a gold **Replaced** badge, its status, and a gold line "Replaced by X,
  but it still runs on devbox and can merge. Stop it there, then delete it on
  GitHub." Its only button is a Danger **Stop and remove from server…**
  ("Removing…" while it runs), behind a confirmation "Stop and remove X?"
  that says Slice pauses it, stops its service and moves its folder aside,
  key included. Afterwards a gold note "X is stopped on devbox and its folder
  there is kept aside. Delete it on GitHub too: Developer settings → GitHub
  Apps → X → Advanced." with a Ghost **Dismiss**.
- **Set up merge App**: **Owner** (GitHub account, filled from the connected
  repository or the GitHub account) and **Server** (mono, filled from the
  open remote repository or the first known one; up to 6 known hosts as small
  **Your servers** buttons). Invalid values show the field's error; an empty
  field shows none. An owner that already has an App says "acme already has
  X on devbox. Setting up again creates a new App; the old one stays listed
  until you stop and remove it." **Create on GitHub** is primary only when both fields are
  valid, next to a muted line saying the server collects the App's key from
  GitHub and the key never reaches this computer.
- A running setup replaces the form with one step block: Preparing ("Getting
  devbox ready": Slice checks the server and copies the App there before
  GitHub's page opens; static text), Creating (**Open
  GitHub again**, **Cancel**), Deploying ("Installing the App on devbox":
  the App's name is known once the server answers; static text, no buttons, no
  spinner), Done ("<app> is set up", the sentence, primary **Install on
  repositories**, **Close**), Unfinished ("<app> isn't running yet": GitHub
  created it and the server has its key, so Slice keeps it; the error in
  coral, primary **Finish install**, which upgrades it, and **Close**; when the
  key never reached the server: "<app> can't run", the error in coral, a muted
  line to forget it and delete it on GitHub, primary **Forget it**
  ("Forgetting…" while it runs) and **Close**), Failed
  ("Setup stopped", the error in coral, **Try again**, **Close**). When GitHub
  already created the App but the server didn't use its code, Failed adds a
  muted line: Try again installs that App without opening GitHub, for up to
  an hour. When an earlier install's answer was lost and its server can't be
  asked, Failed adds a gold line that an App may be running there and a neutral
  **Set up anyway** after Try again, which creates a new App without checking.
- Opening the page re-reads each App's status unless a read is fresh (30 s) or
  running. Scenes: `settings-merge-app-*` (empty, list, preparing, creating,
  deploying, done, unfinished, unfinished-lost, failed, failed-kept, unchecked, current, upgrade,
  upgrading, upgrade-failed, replaced, replaced-confirm, removed).

### Review tools prototype

Open demo PR #1482 and choose **Review tools**. The prototype runs entirely
in memory. Reviewers, answers, commit groupings and structural changes use
sample data. The connected inbox has no prototype controls.

- **AI review** groups matching findings from the two sample reviewers. Compare
  sources, inspect code, dismiss a finding or add it to the pending review.
- **Custom review** combines six specialist checkboxes and an optional rule.
  Run and Stop simulate a review. The sample results do not evaluate the rule.
- **Code tour** traces the refund flow in four stops with optional answers.
  **Ask AI** shows example responses for the PR or a line selection.
- **Semantic changes**, **Commits** and **PR stack** offer three views of the
  same patch. Only the selected PR layer accepts draft comments.
- In **Diff**, select lines to ask a question or suggest replacement
  code. Empty replacement text represents deletion. **Finish review** previews
  the combined draft. Demo submission updates the sample conversation only.

### AutoWiki (Route::AutoWiki)
The repository's wiki, GitHub-wiki style. Pages are Markdown with `[[Page]]`
links; every save is a revision. The model is `slice_core::wiki`. `State::autowiki`
(`src/autowiki.rs`) holds the pages and saves a real repository's to the config
folder; the demo workspace keeps its sample pages (`src/mock_autowiki.rs`) in
memory. It opens from More tools, and from Collaboration, after Automations, while
the connected inbox is the open repository's. A coding tool can write the first pages (`src/autowiki/first.rs`).
Code: `views/autowiki.rs` (+ `list`, `markup`, `sources`, `setup`, `custom`, `progress`,
`report`, `editor`, `drafts`, `history`, `change`, `freshness`, `proposal`, `updates`
submodules). Keys are `autowiki/…`.
- Middle list: "Find a page" filter (/; titles first, then body matches with the
  matching line under the title) and a neutral "New page" button. Pages are
  grouped by section (Start here, Engineering, Process, Operations; new pages
  land in "Other pages"); the open page is highlighted. No match → "Create
  “query”". Muted notes above the pages say what isn't among them: pages made by
  a newer Slice, a damaged file that was set aside, a folder that can't be read,
  or "Session only" when Slice has no config folder.
- Read: section eyebrow, title, "Last edited by X · age · N revisions",
  Edit (E) / History (H) / Delete… (confirm). The body renders headings,
  lists, **bold**, *italic*, `code`, quotes, tables and fenced code
  highlighted with `diff::syntax` (with a Copy button). Links to pages that
  exist are underlined fg. Links to missing pages are amber; clicking one asks
  "Create “X”?" and opens the editor with that title. An "On this page" rail
  of headings shows when the detail is 860px wide or more.
- Sources: a `[^id]` marker in a page's text draws as a small raised number,
  numbered in the order they first appear, in lists and tables too. It is
  `fg_muted`, and the lines keep their height. Pressing it scrolls to its row
  under the page and marks the row briefly. A marker without a source stays as
  typed. The rail, search and its lines treat markers the same way: gone with a
  source, as typed without one. `[[links]]` never show one, and the editor's
  Preview draws them as the page does. A page with more than 500 numbers, or a
  word with more than 24 links and styles, is plain from there: drawing it must
  not hold up the app.
- The Sources list ends the page, under a rule: number, kind icon, then the mono
  path and lines with the short commit, "#123", a commit's short id, or "Note
  from kk, 23 Dec 2026" with what it says. A file row opens its lines in place,
  highlighted, with the cited ones marked, Copy path and Open on GitHub. Pull
  requests and commits open on GitHub. "3 statements have no source" sits right
  of the heading, muted. What the repository couldn't answer sits above the list,
  each gap with an inline **Answer this** box that saves a project note.
- A page AutoWiki wrote says "Current · Managed by AutoWiki · From main at
  a1b2c3d" under its byline; after a person's edit it says "Your page", with "Let
  AutoWiki manage this page" to hand it back. "Current" is only said once Slice has
  read what merged: never without the connected inbox, nor before the first look.
  AutoWiki's mark is the
  wiki icon in an outlined square, never initials in a circle, so it doesn't look
  like a person in the byline or in History.
- How current a page is: one mark takes the age's place in its row, an icon and a
  word so it never rests on colour. The most urgent wins: Updating, Failed
  (danger), Proposal or New page (`fg`), Behind (warning). A page that isn't current has a
  hairline box under its title: "2 merged changes touch this page's sources" with
  the PRs and Update now (commits pushed without a pull request are named too), or
  why the last update failed with Try again, or what
  the running update is doing.
- A proposal is a card with a stronger border, under the page's own buttons and
  their rule, so the two never read as one: what, why in one sentence, the source
  PR, the change, then Accept (the accent), Edit suggestion (E) and Reject. That row
  stays in view at the bottom of the pane while the card is on screen. The page's
  own Edit is left out meanwhile: one button edits, and it never drops the
  suggestion.
  The change shows without a click and wraps, because it is prose. Hiding it hides
  Accept too, so nothing is accepted unseen. Each part of the change says which
  section it is in and has one unchanged line around it. The words that changed are
  marked one by one, never the whole stretch between the first and the last. With several PRs each change sits
  under its own. Edit suggestion opens the editor with the change made and the caret
  at it. Reject asks "Why
  not? (optional)" in the buttons' place, with a **Save as a standing
  instruction** checkbox; Esc brings them back. A proposal to archive says what stays. One
  that no longer fits the text isn't shown, and one that changed while it was on
  screen is refused with a toast. A page AutoWiki would add is a muted row marked
  "New page" in its group; it reads like a page under the same card. Rejected, it
  stays on screen until the person goes on, and says who turned it down and why.
- Archived pages sit in a folded "Archived" group at the end of the list. One opens
  with who archived it and why, and Restore (the accent). It can't be edited.
- Updates: the row at the foot of the list, with where things stand in a word or
  two ("In 8 min", "2 merges waiting", "2 to review", "Paused", "Not connected").
  It opens in the detail, so the pages stay beside it. On top is one card with the
  state now and the one thing to do: Update now, Update 12 pages or Rebuild… (the accent; Rebuild asks first and
  says how many AI jobs), Stop, Try again, Resume. Once everything is checked it says
  how many suggestions wait, with Review (the accent); in any other state that is a
  row under the card. "The wiki is current" is only said when Slice has looked and
  nothing waits. Without the inbox it says "Not connected to GitHub", with Connect
  GitHub, and before the first look "Checking what merged". A rebuild that ended half
  way says how far it is and waits for Go on (the accent). Nothing promises an
  automatic update while updates are paused or manual. Below are the past updates,
  newest first and open. Each page row says what came of it, why, and why it was
  looked at, and opens the page. Then the sentences the checks removed, with Copy,
  and what the jobs used. The first wiki's report is the last row.
- Update settings stand right of the list from 820px of detail, and open above the
  list from a Settings button with less: when, what managed pages do, the two
  limits, pause. "Pages a person edited: AutoWiki always asks first" is a fact, not a
  control. The outline of a first wiki asks "Keep it current" with the same choice.
- History names the PR beside each revision AutoWiki made for one.
- A merged PR that an update covered has one quiet line under its header, "Wiki: 1
  page updated, 1 proposal", which opens that update.
- Editor (edit and new page): title field, Write | Preview tabs, a mono
  Markdown textarea, and a bottom bar with the edit summary, Cancel (Esc; asks
  before discarding changes) and Save page / Create page (Ctrl+S).
  Use the accent only when there is something to save. Single-letter keys are
  ignored while typing.
- What is typed is kept as a draft about a second later. After a restart the
  editor is open on it again, without taking the keyboard. "New page" over an
  open edit keeps that draft for when its page is edited next; it asks before
  discarding where nothing is saved, and stays put when the draft can't be
  written.
- A save that fails, or a page that another window changed or deleted, never
  closes the editor. A row above the bottom bar says why, with the danger icon.
  Save stays off while the page has moved on, so newer text is never replaced.
- History: revisions newest first (avatar, summary, author · age · revision n,
  +/−). The picked revision's change shows whole paragraphs, as a proposal does, or
  in the shared `diff::file_diff` when split (Split | Unified in the toolbar). "Restore this revision" saves the old text
  as a new revision. Esc goes back to the page, as it does from Updates.
- Empty wiki: "This AutoWiki is empty". A real repository offers Generate wiki
  (the accent) beside "Create the first page", over three numbered steps that say
  which tool runs, that it reads the default branch, and that it proposes before
  it writes. Without a tool, a warning says what is missing, with Open Settings.
  The demo workspace has only "Create the first page".
- A wiki with pages and no run has a quiet row at the foot of the list, "Generate
  a wiki…". After a run the row is "How this wiki was written", until no page
  AutoWiki wrote is left. Once updates keep the wiki, Updates takes its place.
- Planning: the tool's latest steps in a mono card, in words ("Reading README.md",
  "Searching for retries"), as every page being written says them, with Cancel. A failure says
  why, with Try again. The list pane is hidden while an empty wiki is planned.
- Proposed pages: one size line (pages, AI jobs, tool, time), then rows by group:
  checkbox, name, questions, pencil. A name of 34 characters fits where the row
  has two columns. A page left out is unchecked and says why.
  The pencil opens the name and questions in place. A problem shows in red under
  its row and turns Generate wiki off. The header and the footer stay while the
  rows scroll. Nothing else is asked here.
- Writing: a strip above the list says "Writing 6 of 13" with a thin bar and
  Stop, on any page. Pressing it opens the run: a row for each page, the
  sentences the checks removed in full with why and Copy, and what the jobs used.
  Pages open from the list as they finish.
- Paused: the strip says "Paused at 5 of 13". The run says why, with Resume (the
  accent) and Dismiss. Another window's run shows its pages without buttons.
  Generate wiki shows a stopped wiki too, instead of proposing pages again.
- Custom setup (`Mode::Setup`, `views/autowiki/custom.rs`): opens from **Setup**
  in Updates, **AutoWiki setup** on the empty start screen, or **+ Add a
  question** / **Instructions and notes** in the first-wiki outline. Four tabs
  (**Questions**, **Instructions**, **Notes**, **Share**; full-width
  `SegmentedControl` on wide windows, wrapping small pill buttons when narrow).
  - **Untrusted repository setup banner:** when `.github/slice-wiki.yml` exists
    on the default branch and hasn't been approved yet (or changed since
    approval), a warning-bordered card summarises its sections, instructions,
    notes and any limit capping, with **Use repository setup** (the accent),
    **Keep my device setup**, and **Inspect file**. Once approved, a neutral
    card offers **Switch back to my device setup** and **Inspect file**. A broken
    or unreadable file shows a danger callout and falls back to the device setup.
  - **Questions:** shows waiting **Questions for you** (shared with Updates; at
    most 1 per PR and 3 waiting, with inline **Save as note** and permanent
    **Skip**), **Add a question** with a live page suggestion (optional attach
    to an existing page, or custom section and title), custom sections/questions
    (removing a question proposes removing its answer, or archiving when none
    remain), and default-question switches.
  - **Instructions:** add/remove standing instructions (placed after fixed rules
    and never able to disable checks) and **Rewrite with new instructions**.
  - **Notes:** add/remove project notes (device notes stay active alongside any
    shared notes from an approved repository setup).
  - **Share:** **Copy setup from…** (brings over questions, instructions and
    settings, leaving project notes behind) and **Share with the repository**
    (`.github/slice-wiki.yml` through the previewed commit-or-PR save dialog,
    with **Include project notes** unchecked by default).
- Scenes: `autowiki`, `autowiki-edit`, `autowiki-preview`, `autowiki-history`,
  `autowiki-new`, `autowiki-empty`, `autowiki-search-empty`,
  `autowiki-missing-link`, `autowiki-overtaken`. Making a wiki: `autowiki-start`,
  `autowiki-no-tool`, `autowiki-by-hand`, `autowiki-planning`,
  `autowiki-no-plan`, `autowiki-setup`, `autowiki-setup-edit`,
  `autowiki-setup-problem`, `autowiki-writing-first`, `autowiki-writing`,
  `autowiki-writing-read`, `autowiki-paused`, `autowiki-elsewhere`,
  `autowiki-finished`. Its pages: `autowiki-page`, `autowiki-sources`,
  `autowiki-written-history`. Kept current: `autowiki-current`, `autowiki-behind`,
  `autowiki-behind-direct`, `autowiki-failed`, `autowiki-updating`, `autowiki-many`, `autowiki-archived`,
  `autowiki-update-history`, `prs-live-wiki`. Proposals: `autowiki-proposal`,
  `autowiki-proposal-several`, `autowiki-proposal-long`, `autowiki-proposal-reject`,
  `autowiki-proposal-edit`, `autowiki-proposal-archive`,
  `autowiki-proposed-page`, `autowiki-proposed-page-rejected`. The list: `autowiki-updates`, and
  `autowiki-updates-current`, `-tried`, `-not-connected`, `-checking`, `-rebuild-stopped`,
  `-due`, `-waiting`, `-running`, `-over-limit`, `-blocked`,
  `-rewritten`, `-rebuild`, `-paused`, `-stopped`, `-empty`, `-failed`,
  `-elsewhere`, `-settings`. Custom setup: `autowiki-custom-questions`,
  `autowiki-custom-instructions`, `autowiki-custom-notes`, `autowiki-custom-asking`.

### API Bot (Route::ApiBot)

API Bot opens a placeholder under the toolbar in all three layouts. The
`api-bot` scene shows its empty state from `views/api_bot.rs`.

## Conventions

- One `State` (src/state.rs). Each area owns a `*Ui` struct in its own file
  (embedded in `State`) for view-local state: selection, open menus, `TextEdit`s.
- Handlers: `.on_press(|s: &mut State| ..)` or `.on_press(|s: &mut State, tx: &mut Tx| ..)`.
- Every element that can change or be interacted with gets a unique, area-prefixed
  `.key("changes/file/3")`.
- Hover/pressed: rune-kit components have them; for custom rows use
  `.hover_fill(..)` / `.press_fill(..)` (and cursor via role/handlers).
- Scrolling lists: bound the height (`.h_full()` + `.min_h(0.0)` on ancestor
  columns) and use `.scroll(..)`; `virtual_rows` for long lists. See
  crates/rune/README.md "Layout rules".
- Global shortcuts are routed in `app::on_key` to functions your area exposes.
- Verify visually and headlessly: `cargo build`, then
  `target/debug/slice --snap target/snaps/<area>.png --scene <scene> --settle`
  (scenes in `app::SCENES`; add `<area>-…` scenes there for states like an open
  menu), and look at the PNG. `--tree out.json` dumps the element tree.
  Scripted input: `--script file.json` (see Rune docs) or `Runtime` in tests.
