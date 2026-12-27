//! History (Route::History): the current branch's commits as dense full-width rows (files,
//! line counts, push state, PR and tags). Opening one focuses on its diff: navigation hides,
//! the toolbar carries the commit's title, Back and newer / older, and a slim strip holds its
//! details and actions above the changed files and diffs.

mod detail;
mod rows;

use std::borrow::Cow;
use std::collections::HashSet;
use std::hash::{Hash, Hasher};
use std::rc::Rc;

use rune::{El, GrowthSpec, Key, KeyEvent, ScrollSpec, TextEdit, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, IconButton, IconButtonVariant, Kit, TextInput};

use crate::icons;
use crate::local::{self, Action};
use crate::state::*;
use crate::theme::{colors, ty};
use crate::ui;

/// Key of the commit listbox.
const LIST_KEY: &str = "history/list";

/// View-local state for this area (embedded in `State`).
#[derive(Default)]
pub struct HistoryUi {
    /// Filter over summary / author / sha / file path.
    pub search: TextEdit,
    /// Only commits that are not pushed yet.
    pub unpushed_only: bool,
    /// SHA of the highlighted card; `None` highlights the first visible one.
    pub selected: Option<String>,
    /// SHA of the commit shown on the commit screen; `None` shows the list.
    pub open: Option<String>,
    /// The open commit's whole message, past the first lines.
    pub full_message: bool,
    /// Navigation shown over an open commit (Ctrl+\); hidden by default to give the diff room.
    pub navigation: bool,
    /// Collapsed file sections, as `"<sha>:<path>"` (files start expanded).
    pub collapsed: HashSet<String>,
    /// SHA of the commit the revert confirmation dialog is open for.
    pub confirm_revert: Option<String>,
}

impl HistoryUi {
    fn query(&self) -> String {
        self.search.text.trim().to_lowercase()
    }
}

/// Whether `c` matches the lower-cased search query (a file path matches once its stats load).
fn matches(c: &Commit, q: &str) -> bool {
    q.is_empty()
        || c.summary.to_lowercase().contains(q)
        || c.author.to_lowercase().contains(q)
        || c.sha.to_lowercase().starts_with(q)
        || c.file_stats().is_some_and(|files| files.iter().any(|f| f.path.to_lowercase().contains(q)))
}

/// Indices into `s.commits` of the checked-out branch's history that pass the filters,
/// newest first.
fn visible(s: &State) -> Vec<usize> {
    let start = crate::profiler::is_recording().then(std::time::Instant::now);
    let q = s.history_ui.query();
    let unpushed_only = s.history_ui.unpushed_only;
    let out: Vec<usize> = s
        .history()
        .into_iter()
        .filter(|&i| matches(&s.commits[i], &q) && (!unpushed_only || s.is_unpushed(&s.commits[i])))
        .collect();
    if let Some(start) = start {
        crate::profiler::record_history_visible(
            s.commits.len(),
            out.len(),
            start.elapsed().as_secs_f64() * 1000.0,
        );
    }
    out
}

/// Index into `s.commits` of the highlighted card, falling back to the first visible one.
fn selected_index(s: &State, vis: &[usize]) -> Option<usize> {
    let sel = s.history_ui.selected.as_deref();
    vis.iter().copied().find(|&i| Some(s.commits[i].sha.as_str()) == sel).or_else(|| vis.first().copied())
}

/// Index into `s.commits` of the commit on the commit screen. A commit that left the list
/// (undone, or filtered out) returns to the list.
fn open_index(s: &State, vis: &[usize]) -> Option<usize> {
    let open = s.history_ui.open.as_deref()?;
    vis.iter().copied().find(|&i| s.commits[i].sha == open)
}

/// SHA of the commit on the commit screen (local repositories load its patch).
pub fn open_sha(s: &State) -> Option<String> {
    open_index(s, &visible(s)).map(|i| s.commits[i].sha.clone())
}

/// Whether a commit is open on screen: navigation hides and the toolbar carries the commit.
pub fn focused(s: &State) -> bool {
    s.route == Route::History && open_index(s, &visible(s)).is_some()
}

/// Whether History currently shows a commit's diff (for the toolbar's Split | Unified).
pub fn shows_diff(s: &State) -> bool {
    open_index(s, &visible(s)).is_some_and(|i| !s.commits[i].files.is_empty())
}

/// Show one commit on the commit screen from another page (Branches, Tags, a merge).
pub fn show_commit(s: &mut State, sha: String) {
    s.history_ui.search.clear();
    s.history_ui.unpushed_only = false;
    open(s, sha);
    s.navigate(Route::History);
}

fn open(s: &mut State, sha: String) {
    if s.history_ui.open.as_ref() != Some(&sha) {
        s.history_ui.full_message = false;
    }
    if crate::profiler::is_recording() {
        let info = s.commits.iter().find(|c| c.sha == sha).map(|c| {
            let stats_files = c.file_stats().as_deref().map_or(0, <[FileStat]>::len);
            format!(
                "{} · {} (loaded_files={}, stats_files={})",
                c.short_sha(),
                c.summary,
                c.files.len(),
                stats_files
            )
        });
        crate::profiler::event(
            crate::profiler::FlowCategory::Action,
            "history::open",
            info.unwrap_or_else(|| sha.clone()),
        );
    }
    s.history_ui.selected = Some(sha.clone());
    s.history_ui.open = Some(sha);
}

/// Back to the list, with the card just shown highlighted and in view.
fn close(s: &mut State, tx: &mut Tx) {
    if let Some(sha) = s.history_ui.open.take() {
        if crate::profiler::is_recording() {
            let files = s.commits.iter().find(|c| c.sha == sha).map_or(0, |c| c.files.len());
            let short = &sha[..7.min(sha.len())];
            crate::profiler::event(
                crate::profiler::FlowCategory::Action,
                "history::close",
                format!("{short} (had {files} files open)"),
            );
        }
        // Drop the open commit's subtree immediately instead of keeping it alive for exit frames.
        tx.instant();
        tx.scroll_into_view(row_key(&sha));
        tx.focus_when_shown(row_key(&sha), false);
    }
}

/// Show the next (`delta` 1, older) or previous (-1, newer) commit in the list.
fn step(s: &mut State, delta: isize, tx: &mut Tx) {
    let vis = visible(s);
    let Some(pos) = open_index(s, &vis).and_then(|i| vis.iter().position(|&v| v == i)) else { return };
    let next = pos as isize + delta;
    if (0..vis.len() as isize).contains(&next) {
        let sha = s.commits[vis[next as usize]].sha.clone();
        tx.instant();
        open(s, sha);
    }
}

fn row_key(sha: &str) -> String {
    format!("history/commit/{sha}")
}

/// Move the highlight `delta` cards within the filtered list and scroll it into view.
fn move_selection(s: &mut State, delta: isize, tx: &mut Tx) {
    let vis = visible(s);
    if vis.is_empty() {
        return;
    }
    let pos = selected_index(s, &vis).and_then(|i| vis.iter().position(|&v| v == i)).unwrap_or(0);
    let next = (pos as isize + delta).clamp(0, vis.len() as isize - 1) as usize;
    let sha = s.commits[vis[next]].sha.clone();
    tx.scroll_into_view(row_key(&sha));
    s.history_ui.selected = Some(sha);
}

/// Keyboard navigation across the full virtualized History list when a commit row has focus.
/// Rune's built-in `focus_group` only sees mounted rows; handling navigation here reaches
/// offscreen commits (including `Home`, `End`, and wrap-around `Up`/`Down`) and scrolls them
/// into view before focusing.
pub(super) fn on_row_key(s: &mut State, sha: &str, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if ev.mods.cmd || ev.mods.ctrl || ev.mods.alt {
        return false;
    }
    let vis = visible(s);
    if vis.is_empty() || open_index(s, &vis).is_some() {
        return false;
    }
    let pos = vis.iter().position(|&i| s.commits[i].sha == sha).unwrap_or(0);
    let next = match ev.key {
        Key::Home => 0,
        Key::End => vis.len() - 1,
        Key::Up => (pos + vis.len() - 1) % vis.len(),
        Key::Down => (pos + 1) % vis.len(),
        Key::PageUp => pos.saturating_sub(10),
        Key::PageDown => (pos + 10).min(vis.len() - 1),
        _ => return false,
    };
    let target = row_key(&s.commits[vis[next]].sha);
    tx.scroll_into_view(target.clone());
    tx.focus_when_shown(target, true);
    true
}

/// Up/Down in the search field move the highlight; Return opens it.
fn on_search_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if ev.mods.cmd || ev.mods.alt {
        return false;
    }
    match ev.key {
        Key::Up => move_selection(s, -1, tx),
        Key::Down => move_selection(s, 1, tx),
        Key::Enter => match selected_index(s, &visible(s)) {
            Some(i) => {
                tx.instant();
                open(s, s.commits[i].sha.clone());
            }
            None => return false,
        },
        _ => return false,
    }
    true
}

/// On the commit screen: Esc back to the list, K newer, J older. Never while typing.
pub fn on_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let m = ev.mods;
    if tx.text_focused() || m.cmd || m.ctrl || m.alt || s.history_ui.open.is_none() || s.history_ui.confirm_revert.is_some() {
        return false;
    }
    match &ev.key {
        Key::Escape => close(s, tx),
        Key::Text(t) if t.eq_ignore_ascii_case("j") => step(s, 1, tx),
        Key::Text(t) if t.eq_ignore_ascii_case("k") => step(s, -1, tx),
        _ => return false,
    }
    true
}

pub fn view(s: &State, k: &Kit, layer: &mut Vec<El>) -> El {
    let vis = visible(s);
    let page = col().key("history").grow(1.0).min_w(0.0).h_full().min_h(0.0).fill(colors().bg);
    match open_index(s, &vis) {
        Some(i) => page.child(crate::profiler::view_span("history::detail", || {
            detail::view(s, &s.commits[i], k, layer)
        })),
        None => page
            .child(search_bar(s, k))
            .child(crate::profiler::view_span("history::list", || list(s, &vis, k))),
    }
}

// ---------------------------------------------------------------------------
// The list

/// The search field and the "Not pushed" filter, in the shared 44pt header row.
fn search_bar(s: &State, k: &Kit) -> El {
    let mut input = TextInput::new(&s.history_ui.search)
        .placeholder("Filter by summary, author, SHA or file")
        .label("Filter commits")
        .leading_icon(&icons::SEARCH)
        .width(None)
        .on_edit(|s: &mut State| &mut s.history_ui.search)
        .on_key(on_search_key);
    if !s.history_ui.search.text.is_empty() {
        input = input.clear_button();
    }
    let mut bar = ui::list_header("history/search-bar").child(input.build(k).key("history/search").grow(1.0));
    let any_unpushed = s.history().into_iter().any(|i| s.is_unpushed(&s.commits[i]));
    if any_unpushed || s.history_ui.unpushed_only {
        bar = bar.child(
            Button::new("Not pushed")
                .icon(&icons::ARROW_UP)
                .variant(ButtonVariant::Ghost)
                .pressed(s.history_ui.unpushed_only)
                .help("Show only commits that are not pushed yet")
                .on_press(|s: &mut State| s.history_ui.unpushed_only ^= true)
                .build(k)
                .key("history/unpushed-only"),
        );
    }
    bar
}

fn list(s: &State, vis: &[usize], k: &Kit) -> El {
    if vis.is_empty() {
        return no_results(s, k);
    }
    let sel = selected_index(s, vis);
    let mut keys_hasher = std::collections::hash_map::DefaultHasher::new();
    vis.len().hash(&mut keys_hasher);
    for &i in vis {
        s.commits[i].sha.hash(&mut keys_hasher);
    }
    let keys_version = keys_hasher.finish();
    let vis_rc = Rc::new(vis.to_vec());
    let key_vis = Rc::clone(&vis_rc);
    let build_vis = Rc::clone(&vis_rc);
    let kit = k.clone();

    // Arrow keys move focus between rows; Return or a click opens one.
    // Virtualized so returning to a 500-commit list only mounts/shapes visible rows (+ overscan).
    col()
        .key(LIST_KEY)
        .role("listbox")
        .label("Commits")
        .focus_group()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .px(8.0)
        .py(6.0)
        .scroll(ScrollSpec::default())
        .child(
            col()
                .key("history/list/rows")
                .w_full()
                .min_w(0.0)
                .gap(2.0)
                .growth(GrowthSpec::default())
                .virtual_rows(
                    vis.len(),
                    rows::ROW_H,
                    move |s: &State, idx: usize| {
                        let ci = key_vis[idx];
                        Cow::Owned(row_key(&s.commits[ci].sha))
                    },
                    move |s: &State, idx: usize| {
                        let ci = build_vis[idx];
                        let (c, selected) = (&s.commits[ci], Some(ci) == sel);
                        // Kept between frames, so typing in the search field doesn't build every row again.
                        rune::memo(row_key(&c.sha), rows::version(s, c, selected), || {
                            rows::view(s, c, selected, &kit)
                        })
                    },
                )
                .virtual_row_heights(|_s: &State, _idx: usize| Some(rows::ROW_H))
                .virtual_rows_version(keys_version)
                .virtual_overscan(0.75, 0.35),
        )
}

/// Empty search result state in the list.
fn no_results(s: &State, k: &Kit) -> El {
    let q = s.history_ui.search.text.trim().to_owned();
    let filtered = !q.is_empty() || s.history_ui.unpushed_only;
    let (title, hint) = if !q.is_empty() {
        (format!("No commits match “{q}”"), "Search matches summaries, authors, SHAs and file paths.")
    } else if filtered {
        ("Every commit is pushed".to_owned(), "")
    } else {
        ("No commits yet".to_owned(), "Commits on this branch show up here.")
    };
    let clear = filtered.then(|| {
        Button::new("Clear filters")
            .variant(ButtonVariant::Neutral)
            .on_press(|s: &mut State| {
                s.history_ui.search = TextEdit::default();
                s.history_ui.unpushed_only = false;
            })
            .build(k)
            .key("history/clear-search")
    });
    ui::empty_state("history/no-results", ui::EmptyKind::Detail, &icons::HISTORY, &title, hint, clear)
}

// ---------------------------------------------------------------------------
// The commit screen

/// The toolbar's leading side over an open commit: Back to History, the title and short SHA.
pub fn toolbar_lead(s: &State, k: &Kit) -> Option<El> {
    let m = colors();
    let c = &s.commits[open_index(s, &visible(s)).filter(|_| s.route == Route::History)?];
    Some(
        row()
            .key("history/commit-lead")
            .shrink()
            .min_w(0.0)
            .gap(10.0)
            .center_y()
            .child(
                Button::new("History")
                    .icon(&crate::views::review::shell_header::CHEVRON_LEFT)
                    .variant(ButtonVariant::Ghost)
                    .help("Back to the list")
                    .shortcut("Esc")
                    .on_press(close)
                    .build(k)
                    .key("history/back"),
            )
            .child(row().w(1.0).h(18.0).fill(m.border_strong))
            .child(
                text(c.summary.clone())
                    .key("history/title")
                    .font(ty::ROW_TITLE)
                    .color(m.fg)
                    .help(c.summary.clone())
                    .truncate()
                    .shrink()
                    .min_w(0.0),
            )
            .child(text(c.short_sha().to_owned()).font(ty::META_MONO).color(m.fg_faint)),
    )
}

/// "n of m" and newer / older, in the toolbar over an open commit.
pub fn toolbar_steps(s: &State, k: &Kit) -> Option<El> {
    let m = colors();
    let vis = visible(s);
    let i = open_index(s, &vis).filter(|_| s.route == Route::History)?;
    let pos = vis.iter().position(|&v| v == i).unwrap_or(0);
    let nav = |icon: &'static rune::Icon, key: &str, label: &str, shortcut: &str, delta: isize, enabled: bool| {
        IconButton::new(icon)
            .variant(IconButtonVariant::GhostMuted)
            .label(label)
            .shortcut(shortcut)
            .disabled(!enabled)
            .on_press(move |s: &mut State, tx: &mut Tx| step(s, delta, tx))
            .build(k)
            .key(key.to_owned())
    };
    Some(
        row()
            .key("history/steps")
            .gap(2.0)
            .center_y()
            .child(text(format!("{} of {}", pos + 1, vis.len())).font(ty::COUNT).color(m.fg_muted).pr(6.0))
            .child(nav(&icons::CHEVRON_UP, "history/newer", "Newer commit", "K", -1, pos > 0))
            .child(nav(&icons::CHEVRON_DOWN, "history/older", "Older commit", "J", 1, pos + 1 < vis.len()))
            .child(row().w(1.0).h(18.0).ml(10.0).fill(m.border_strong)),
    )
}

// ---------------------------------------------------------------------------
// Actions (mock)

/// Open the revert confirmation for `sha`.
fn ask_revert(s: &mut State, sha: &str) {
    s.history_ui.confirm_revert = Some(sha.to_owned());
}

/// Confirmed revert: prepend a mock "Revert …" commit with the inverse diff.
fn revert(s: &mut State, tx: &mut Tx) {
    let Some(sha) = s.history_ui.confirm_revert.take() else { return };
    if s.is_local() {
        return local::dispatch(s, Action::Revert(sha), tx);
    }
    let Some(orig) = s.commits.iter().find(|c| c.sha == sha).cloned() else { return };
    let new_sha = mock_sha(&orig.sha, s.commits.len());
    let commit = Commit {
        stats: None,
        sha: new_sha.clone(),
        summary: format!("Revert \"{}\"", orig.summary),
        description: format!("This reverts commit {}.", orig.sha),
        author: s.account.login.clone(),
        author_initials: s.account.initials.clone(),
        age: "just now".into(),
        unpushed: true,
        tags: Vec::new(),
        files: orig.files.iter().map(invert).collect(),
    };
    s.commits.insert(0, commit);
    s.branch_mut().ahead += 1;
    open(s, new_sha);
    s.toast(format!("Reverted {}", orig.short_sha()), false, tx);
}

/// Undo an unpushed commit: its files go back into Changes (included), the commit disappears.
fn undo(s: &mut State, sha: &str, tx: &mut Tx) {
    if s.is_local() {
        let message = format!("Undo {} on {}? The index and working files will be preserved. Publication is checked against locally fetched refs.", &sha[..7], s.branch().name);
        return local::confirm(s, Action::Undo(sha.into()), message);
    }
    let Some(pos) = s.commits.iter().position(|c| c.sha == sha && c.unpushed) else { return };
    let commit = s.commits.remove(pos);
    let n = commit.files.len();
    let short = commit.short_sha().to_owned();
    for f in commit.files {
        match s.changes.iter_mut().find(|c| c.path == f.path) {
            Some(existing) => existing.included = true,
            None => s.changes.push(ChangedFile {
                path: f.path.clone(),
                status: if f.unified.starts_with("@@ -0,0 ") { FileStatus::Added } else { FileStatus::Modified },
                included: true,
                diff: f,
            }),
        }
    }
    let b = s.branch_mut();
    b.ahead = b.ahead.saturating_sub(1);
    s.history_ui.selected = None;
    s.history_ui.open = None;
    let files = if n == 1 { "1 file".to_owned() } else { format!("{n} files") };
    s.toast(format!("Undid {short} · {files} back in Changes"), false, tx);
}

/// Swap additions and deletions (and the hunk ranges) of a unified diff.
fn invert(d: &FileDiff) -> FileDiff {
    let lines: Vec<String> = d
        .unified
        .lines()
        .map(|l| {
            if let Some(rest) = l.strip_prefix("@@ ") {
                // "@@ -a,b +c,d @@ ctx" -> "@@ -c,d +a,b @@ ctx"
                let mut parts = rest.splitn(3, ' ');
                match (parts.next(), parts.next(), parts.next()) {
                    (Some(old), Some(new), tail) => {
                        let tail = tail.map(|t| format!(" {t}")).unwrap_or_default();
                        format!("@@ -{} +{}{tail}", &new[1..], &old[1..])
                    }
                    _ => l.to_owned(),
                }
            } else if let Some(rest) = l.strip_prefix('+') {
                format!("-{rest}")
            } else if let Some(rest) = l.strip_prefix('-') {
                format!("+{rest}")
            } else {
                l.to_owned()
            }
        })
        .collect();
    // The file after the revert is the file before the commit.
    let mut out = FileDiff::new(&d.path, &(lines.join("\n") + "\n"));
    out.head = d.base().map(Into::into);
    out
}

/// A deterministic, fake 40-hex SHA derived from `seed`.
fn mock_sha(seed: &str, salt: usize) -> String {
    use std::hash::{Hash, Hasher};
    let mut out = String::new();
    for round in 0..3u8 {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (seed, salt, round).hash(&mut h);
        out.push_str(&format!("{:016x}", h.finish()));
    }
    out.truncate(40);
    out
}

// ---------------------------------------------------------------------------
// Headless scenes (registered in `app::SCENES`)

/// History filtered by "ledger".
pub fn scene_search(s: &mut State) {
    s.route = Route::History;
    s.history_ui.search = TextEdit::new("ledger");
}

/// History filtered to nothing: the empty search state.
pub fn scene_no_results(s: &mut State) {
    s.route = Route::History;
    s.history_ui.search = TextEdit::new("zzz");
}

/// An unpushed commit open (shows "Undo commit").
pub fn scene_unpushed(s: &mut State) {
    s.route = Route::History;
    if let Some(sha) = s.commits.iter().find(|c| c.unpushed).map(|c| c.sha.clone()) {
        open(s, sha);
    }
}

/// A pushed commit with a description open.
pub fn scene_pushed(s: &mut State) {
    s.route = Route::History;
    if let Some(sha) = s.commits.iter().find(|c| !c.unpushed && !c.description.is_empty()).map(|c| c.sha.clone()) {
        open(s, sha);
    }
}

/// The revert confirmation dialog open.
pub fn scene_revert_dialog(s: &mut State) {
    scene_pushed(s);
    s.history_ui.confirm_revert = s.history_ui.open.clone();
}

/// An open commit in split mode: each side scrolls on its own and the card fits the window.
pub fn scene_split(s: &mut State) {
    scene_unpushed(s);
    s.diff_mode = DiffMode::Split;
}

/// Only the commits that are not pushed.
pub fn scene_unpushed_only(s: &mut State) {
    s.route = Route::History;
    s.history_ui.unpushed_only = true;
}

/// A search that matches a file path, not a summary.
pub fn scene_file_search(s: &mut State) {
    s.route = Route::History;
    s.history_ui.search = TextEdit::new("metrics.ts");
}

/// A commit with several files and a long message: the file list and the clamped message.
pub fn scene_many_files(s: &mut State) {
    scene_unpushed(s);
    let extra: Vec<FileDiff> = s.changes.iter().map(|c| c.diff.clone()).collect();
    if let Some(c) = s.commits.iter_mut().find(|c| Some(&c.sha) == s.history_ui.open.as_ref()) {
        c.files.extend(extra);
        c.description = "Moves the hard-coded 5s timeout into LedgerConfig so ops can tune it per environment.\n\n\
            Refund batches regularly take longer than five seconds, and the only fix so far has been a redeploy. \
            The timeout now comes from LEDGER_TIMEOUT_MS, with a separate refund timeout for slow batches.\n\n\
            The client reads both once at start-up. Tests cover the defaults and the overrides."
            .into();
    }
}
