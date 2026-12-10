# Mila — frontend design spec

Mila (mila.red) is a Linux desktop git client written in Rust with [Rune](https://github.com/anomalyco/rune)
(GPU UI framework) and its component kit `rune-kit`, pinned to one `dev` rev in `Cargo.toml`.
A local checkout of Rune for reading docs/source/examples is at
`/tmp/claude-1000/-home-krkea--t3-chats-2026-12-09-create-a-gpui-project-called-294824a7/72e85f4e-36e2-4954-b6c3-d064b2de0d7d/scratchpad/rune-src/rune`
(start with `crates/rune/README.md`, `crates/rune-kit/README.md`, `crates/rune-kit/examples/`).
This spec is the "UI mixture" chosen for v1 of the frontend.

## The mixture

| Taken from | What |
|---|---|
| Paper file "Guided Review — Desktop concepts" (00 · Overview) | Structure: three panes "like Mail", GitHub Desktop parity and naming, sizes, type scale, dark grey palette, Geist fonts, radii, button anatomy, "one sync button", "Briefing" overview order, "next action" rule |
| Mila brand (red.mila.Mila icon) | Accent is **cherry red** (`theme.primary` #DC1F3D) instead of orange. Same rule: **at most one cherry button per screen; none when nothing is waiting on the user** |
| Linux / Hyprland | No macOS traffic lights. Shortcuts use **Ctrl** where the design shows ⌘ (`actions.rs`). Window is tiled by the compositor, so no custom titlebar |
| Dropped for now | Claude-written review guides/chapters, agents, Electron-specific bits |

**Frontend only.** Mila does not read or write real git repositories yet.
Everything runs on mock data in `src/mock.rs` / `src/state.rs`. But the UI must
be **fully interactive**: every control does something visible against the
mock state (select, navigate, type, toggle, include/exclude, "commit" moves
files into History, "push" runs a fake progress then clears the ahead count,
dialogs open/close, keyboard shortcuts work, hover/pressed/focus states exist).
Fake latency for network-ish actions: `s.run_op(MockOp::Push, 1.2, tx)`; `state::poll`
calls `views::toolbar::complete_op` when it is due. Toasts: `s.toast("…", false, tx)`.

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

- Sidebar toggles with Ctrl+\ (`state.sidebar_visible`).
- Toolbar spans list + detail only.

## Tokens

`src/theme.rs`: `theme::kit()` returns the rune-kit `Kit` seeded with Mila's colours
(use it for every rune-kit component), `theme::mila()` the exact design colours,
`theme::size::*` layout constants, `theme::ty::*` the type scale as `TextStyle`s.
Colours are **themeable**: `theme::presets()` are built in (Mila Dark is the stock
theme, plus Mila Light, Midnight, Forest, Sand, High Contrast), and people make their
own in Settings → Appearance (`views/settings/theme.rs`), saved as text files in
`~/.config/mila/themes/` (`theme::store`). `app::view` applies the chosen theme each
frame, so read colours through `mila()` / `kit()` / `code()` every time; never cache
them (caches of derived colours key on `theme::generation()`).
Never hard-code colours in views.
Greys: bg #18191B, pane #1A1B1D, surface #1E1F22, raised #232528, muted #2A2C30
(selected row), hover #25272A, border #303236, border_strong #42454A.
Text: fg #EFF0F1, fg_muted #9C9EA3, fg_faint #6C6E73. Cherry primary #DC1F3D.
Status: success #4CC38A, danger #F2555F, warning #E9B44C.
Radii 4 / 6 / 8. Fonts "Geist" / "Geist Mono" (bundled; `Family::Sans` / `Family::Mono`).

Type scale (`theme::ty`): TITLE 20/28 600 · ROW_TITLE 15/22 600 · BODY 14/22
(fg_muted) · LABEL 13/20 (LABEL_MEDIUM 500 when active) · COUNT 12/17 tnum ·
EYEBROW 11/16 500 UPPERCASE · META 11/16 fg_muted · MONO 12/22 (SHAs, paths, code).

## Building blocks

- **rune-kit first** (built with `&theme::kit()`): `Button` (variants, sizes,
  `.shortcut(..)`), `IconButton`, `Checkbox`, `SegmentedControl`, `TextInput` /
  `TextArea` (state is a `rune::TextEdit` in your `*Ui` struct), `Field`, `Badge`,
  `Keybind`, `Popover`, `Select`, `Combobox`/`PopupList`, `Menu`/`context_menu`,
  `Dialog`, `Tooltip`, `Toast`/`ToastRegion`, `Collapsible`, `Spinner`, `Divider`,
  `shell::SidebarRow`/`Sidebar`, `diff::{parse, DiffState, DiffView}` (unified +
  split). Overlays take `.build(&k, layer)` and push into the `layer` vec your
  `view` receives (mounted at the root by `rune_kit::root`).
- **Mila atoms** in `src/ui.rs`: `icon(&icons::X, color)`, `eyebrow`, `count`,
  `avatar`, `unread_badge`.
- **Icons**: `src/icons.rs` (Lucide line icons as `rune::Icon` statics, e.g.
  `icons::GIT_BRANCH`). Rune-kit also has `rune_kit::glyphs::*`.
- The primary cherry button: rune-kit `Button` with the variant whose fill is the
  kit accent (check `ButtonVariant` in rune-kit; the kit's accent is cherry). One per screen.

## Areas and what they show

### Sidebar (220px, surface)
- Header 52px, padding-left 20px: Mila logo (20px, `icons::LOGO`, the
  red.mila.Mila app icon) and text "Mila" 13/600 at left; 28×28
  hide-sidebar IconButton (panel-left) at right.
- Repository picker 44px: raised bg, 1px border, radius 8. 20px repo tile
  avatar (initial), "acme/payments-api" 13/500 + "github.com" 11px below,
  chevrons-up-down at right. Click / Ctrl+T opens a popover list of repos with
  a filter input; choosing one switches `active_repo` (toast).
- Sections (16px gap above each, header 28px):
  - WORKSPACE: Changes (count = changes.len()) Ctrl+1, History (↑n unpushed) Ctrl+2,
    Guided review, Stashes, Tags, AutoWiki (page count), API Bot.
  - BRANCHES (+ button → inline new-branch input; Enter creates branch from
    current, switches to it, toast; Esc cancels): current branch has a check
    and weight 500. Click a branch → Route::Branch(i). Right side shows ↑/↓
    counts when non-zero.
  - PULL REQUESTS: Waiting on you (cherry unread badge count), Your PRs (count).
- Account footer 56px, top border: 24px round "KK" avatar, "kk on github.com"
  and "Fetched 2 min ago" (meta), sun icon button at right (toast "Light
  appearance comes later").

### Toolbar (52px, border-bottom, spans list + detail)
- Left: when sidebar hidden, a show-sidebar IconButton. Then the current
  context: branch switcher button (git-branch icon + current branch name +
  chevron) opening a popover of branches with filter; choosing switches
  `current_branch` (toast).
- Middle/right: Split | Unified segmented toggle when the current view shows a
  diff (Changes, History, PR files) — bound to `state.diff_mode` (Ctrl+⇧+D).
- Right: the ONE sync button driven by `state.sync_state()`:
  Idle "Fetch origin" (meta "Last fetched 2 min ago"), Ahead "Push origin ↑n",
  Behind "Pull origin ↓n", Unpublished "Publish branch", InProgress spinner-ish
  label ("Pushing…"). Secondary style normally; it is the cherry primary ONLY
  when it is the next action (Ahead/Behind/Unpublished AND no uncommitted
  included changes). Mock ops mutate state (push → ahead 0, commits.unpushed =
  false; pull → behind 0 and prepend fake commits; fetch → last_fetched "just
  now", sometimes reveals behind 1). Ctrl+P / Ctrl+⇧+P / Ctrl+⇧+T.
- Overlays module also renders toasts (bottom-centre stack, raised bg,
  border, radius 8, shadow; error = danger icon) from `state.toasts`.

### Changes (Route::Changes)
- Middle list: header row "4 changed files" with a select-all checkbox; file
  rows (checkbox, status icon colored: added success, modified warning,
  deleted danger, renamed fg_muted; path with dir in fg_muted and filename in
  fg). Click selects file → diff in detail. Checkbox toggles `included`.
  Right-click or ellipsis → small menu: Discard changes (confirmation dialog,
  removes from mock list), Copy path (toast), Ignore (toast).
- Bottom of list: commit box — summary TextInput ("Summary (required)"),
  description TextInput ("Description"), cherry primary button
  "Commit to <branch>" with keycap "Ctrl ↵" (disabled if no summary or nothing
  included). Commit (button or Ctrl+Enter) creates a mock `Commit` from
  included files (unpushed=true), removes them from `changes`, bumps
  `branch.ahead`, clears inputs, toast "Committed 3 files".
  When there is no primary-worthy action, no cherry on screen.
- Detail: file diff via `diff::DiffView` (owned here: unified AND split modes,
  line numbers, +/- tints, hunk headers, sticky-ish file header with path,
  +adds/−dels counts, mono 12/22). Empty state when no changes: "No local
  changes" with a hint to switch branch or fetch.

### History (Route::History)
- Middle list: search TextInput (filters by summary/author/sha). Commit rows
  (two lines: summary 13/500 truncated; meta "author · age" + short sha mono),
  unpushed commits show an ↑ marker, tags as small pills. Click selects.
  Up/Down arrow keys move selection when the list is focused.
- Detail: commit header (summary as title 20/28, description body, author
  avatar + name + age, full sha mono with copy IconButton → toast), list of
  changed files (+/− counts) as collapsible sections each rendering DiffView.
  Context actions: "Revert this commit" secondary (confirmation, then toast),
  "Copy SHA". Unpushed commit: "Undo commit" (moves files back into Changes).

### Branch overview (Route::Branch(i)) — "Your branch" / "The Briefing"
Order (from the design): 1 title + status line, 2 intent headline, 3 ONE next
action + one secondary action, 4 sections, 5 collapsed details.
- Middle list: the branch's commits (mock: for the current branch use
  unpushed + recent; for others derive from `last_commit_*`), and below,
  "Compare with main" summary.
- Detail: title = branch name (mono), status line (ahead/behind, published,
  last commit age, author). Next-action rule from the design:
  uncommitted changes → "Commit" (goes to Changes);
  ahead & no PR → "Create Pull Request" (cherry, opens a create-PR dialog:
  title + body inputs, base branch select; creating adds a mock PR with
  mine=true, links branch.pull_request, toast);
  has PR → "View Pull Request" (NOT cherry, secondary) → Route::PullRequests
  with that PR selected. Non-current branch: "Switch to branch" primary.
  Secondary actions menu: Rename (inline input), Delete (confirm; not for
  current/main), Merge into current (toast).
- Collapsed "Details" disclosure: upstream, created, tracking info.

### Pull requests (Route::PullRequests(filter))
- Middle list: segmented "Waiting on you | Yours" (syncs with route); PR rows:
  state icon (open: git-pull-request in success; draft: fg_faint; merged:
  git-merge in fg_muted; closed: danger), title 13/500, "#1482 · priya · 1 hour
  ago", checks dot (passing success, failing danger, pending warning), +/−
  counts, unread dot (cherry). Selecting marks read.
- Detail: header (title, #number, state pill, "priya wants to merge
  priya/ledger-refunds into main"), tabs: Conversation | Files changed (count).
  Conversation: body text, comments list, new comment TextInput + "Comment"
  button (adds mock comment). Files changed: DiffView per file.
  Review: when review_requested — a "Review" bar with Approve / Request
  changes / Comment choice + summary input and the ONE cherry button
  "Submit review" (keycap Ctrl ↵ not required); submitting sets
  review_requested=false, toast, adds a comment. "Check out branch" secondary
  (switches current_branch if branch exists, toast). "Open on GitHub"
  ghost (toast; don't actually open a browser).

### AutoWiki (Route::AutoWiki)
The repository's wiki, GitHub-wiki style. Pages are Markdown with `[[Page]]`
links; every save is a revision (`State::autowiki`, mock data in
`src/mock_autowiki.rs`). Code: `views/autowiki.rs` (+ `markup`, `editor`,
`history` submodules). Keys are `autowiki/…`.
- Middle list: "Find a page" filter (/; titles first, then body matches with the
  matching line under the title) and a neutral "New page" button. Pages are
  grouped by section (Start here, Engineering, Process, Operations; new pages
  land in "Other pages"); the open page is highlighted. No match → "Create
  “query”".
- Read: section eyebrow, title, "Last edited by X · age · N revisions",
  Edit (E) / History (H) / Delete… (confirm). The body renders headings,
  lists, **bold**, *italic*, `code`, quotes, tables and fenced code
  highlighted with `diff::syntax` (with a Copy button). Links to pages that
  exist are underlined fg. Links to missing pages are amber; clicking one asks
  "Create “X”?" and opens the editor with that title. An "On this page" rail
  of headings shows when the detail is 860px wide or more.
- Editor (edit and new page): title field, Write | Preview tabs, a mono
  Markdown textarea, and a bottom bar with the edit summary, Cancel (Esc; asks
  before discarding changes) and the cherry Save page / Create page (Ctrl+S),
  which is cherry only when there is something to save. Single-letter keys are
  ignored while typing.
- History: revisions newest first (avatar, summary, author · age · revision n,
  +/−). The picked revision's change shows in the shared `diff::file_diff`
  (Split | Unified in the toolbar). "Restore this revision" saves the old text
  as a new revision. Esc goes back to the page.
- Empty wiki: "This AutoWiki is empty" with "Create the first page".
- Scenes: `autowiki`, `autowiki-edit`, `autowiki-preview`, `autowiki-history`,
  `autowiki-new`, `autowiki-empty`, `autowiki-search-empty`,
  `autowiki-missing-link`.

### API Bot (Route::ApiBot)
Placeholder for now: sidebar row (bot icon) under WORKSPACE and a centred empty
state "API Bot is coming" under the toolbar. Code: `views/api_bot.rs`, keys
`api-bot/…`, scene `api-bot`. When it gets content, add an `ApiBotUi` struct there
and embed it in `State`.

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
  `target/debug/mila --snap target/snaps/<area>.png --scene <scene> --settle`
  (scenes in `app::SCENES`; add `<area>-…` scenes there for states like an open
  menu), and look at the PNG. `--tree out.json` dumps the element tree.
  Scripted input: `--script file.json` (see Rune docs) or `Runtime` in tests.
