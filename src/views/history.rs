//! History (Route::History): the current branch's commits in the middle list,
//! the selected commit's header, actions and file diffs in the detail pane.

mod detail;

use std::collections::HashSet;

use rune::{El, Key, KeyEvent, TextEdit, Tx, col, row};
use rune_kit::{Button, ButtonVariant, Kit, TextInput};

use crate::icons;
use crate::local::{self, Action};
use crate::state::*;
use crate::theme::{colors, size};
use crate::ui;

/// Key of the commit listbox.
const LIST_KEY: &str = "history/list";

/// View-local state for this area (embedded in `State`).
#[derive(Default)]
pub struct HistoryUi {
    /// Filter over summary / author / sha.
    pub search: TextEdit,
    /// SHA of the selected commit; `None` selects the first visible one.
    pub selected: Option<String>,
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

/// Whether `c` matches the lower-cased search query.
fn matches(c: &Commit, q: &str) -> bool {
    q.is_empty()
        || c.summary.to_lowercase().contains(q)
        || c.author.to_lowercase().contains(q)
        || c.sha.to_lowercase().starts_with(q)
}

/// Indices into `s.commits` of the checked-out branch's history that pass the search
/// filter, newest first.
fn visible(s: &State) -> Vec<usize> {
    let q = s.history_ui.query();
    s.history().into_iter().filter(|&i| matches(&s.commits[i], &q)).collect()
}

/// Index into `s.commits` of the selected commit, falling back to the first visible one.
fn selected_index(s: &State, vis: &[usize]) -> Option<usize> {
    let sel = s.history_ui.selected.as_deref();
    vis.iter().copied().find(|&i| Some(s.commits[i].sha.as_str()) == sel).or_else(|| vis.first().copied())
}

pub fn selected_sha(s: &State) -> Option<String> {
    selected_index(s, &visible(s)).map(|i| s.commits[i].sha.clone())
}

/// Whether History currently shows a commit's diff (for the toolbar's Split | Unified).
pub fn shows_diff(s: &State) -> bool {
    selected_index(s, &visible(s)).is_some_and(|i| !s.commits[i].files.is_empty())
}

fn row_key(sha: &str) -> String {
    format!("history/commit/{sha}")
}

/// Move the selection `delta` rows within the filtered list and scroll it into view.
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

/// Up/Down in the search field move the list selection.
fn on_search_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if ev.mods.cmd || ev.mods.alt {
        return false;
    }
    match ev.key {
        Key::Up => move_selection(s, -1, tx),
        Key::Down => move_selection(s, 1, tx),
        _ => return false,
    }
    true
}

pub fn view(s: &State, k: &Kit, layer: &mut Vec<El>) -> El {
    let m = colors();
    let vis = visible(s);
    let sel = selected_index(s, &vis);

    let list = col()
        .key("history/list-pane")
        .w(size::LIST_W)
        .h_full()
        .min_h(0.0)
        .fill(m.pane)
        .border_sides([0.0, 1.0, 0.0, 0.0], m.border)
        .child(search_bar(s, k))
        .child(commit_list(s, k, &vis, sel));

    let detail = match sel {
        Some(i) if s.is_local() && i != 0 => match s.local.patch_status(&s.commits[i].sha) {
            None => detail::empty("Loading commit…", "Reading the patch from Git."),
            Some(Err(_)) => detail::empty("Cannot load this patch", "Refresh the repository to retry."),
            Some(Ok(())) => detail::view(s, &s.commits[i], k, layer),
        },
        Some(i) => detail::view(s, &s.commits[i], k, layer),
        None if s.history().is_empty() => detail::empty("No commits yet", "Commits on this branch show up here."),
        None => detail::empty("No commit selected", "Pick a commit in the list to see its changes."),
    };

    row().key("history").grow(1.0).h_full().min_h(0.0).child(list).child(detail)
}

/// The list's pane header: the search field, in the shared 44pt header row.
fn search_bar(s: &State, k: &Kit) -> El {
    let mut input = TextInput::new(&s.history_ui.search)
        .placeholder("Filter by summary, author or SHA")
        .label("Filter commits")
        .leading_icon(&icons::SEARCH)
        .width(None)
        .on_edit(|s: &mut State| &mut s.history_ui.search)
        .on_key(on_search_key);
    if !s.history_ui.search.text.is_empty() {
        input = input.clear_button();
    }
    ui::list_header("history/search-bar").px(8.0).child(input.build(k).key("history/search").grow(1.0))
}

fn commit_list(s: &State, k: &Kit, vis: &[usize], sel: Option<usize>) -> El {
    if vis.is_empty() {
        return no_results(s, k);
    }
    let rows: Vec<El> = vis
        .iter()
        .map(|&i| {
            let c = &s.commits[i];
            let sha = c.sha.clone();
            ui::commit_row(
                row_key(&c.sha),
                ui::CommitRowInfo {
                    summary: &c.summary,
                    author: &c.author,
                    age: &c.age,
                    short_sha: c.short_sha(),
                    unpushed: s.is_unpushed(c),
                    tags: &c.tags,
                },
                Some(i) == sel,
                k,
            )
            .on_press(move |s: &mut State| s.history_ui.selected = Some(sha.clone()))
        })
        .collect();
    ui::list_body(LIST_KEY, "Commits").children(rows)
}

/// Empty search result state in the list.
fn no_results(s: &State, k: &Kit) -> El {
    let q = s.history_ui.search.text.trim().to_owned();
    let (title, hint) = if q.is_empty() {
        ("No commits yet".to_owned(), "")
    } else {
        (format!("No commits match “{q}”"), "Search matches summaries, authors and SHAs.")
    };
    let clear = (!q.is_empty()).then(|| {
        Button::new("Clear filter")
            .variant(ButtonVariant::Neutral)
            .on_press(|s: &mut State| s.history_ui.search = TextEdit::default())
            .build(k)
            .key("history/clear-search")
    });
    ui::empty_state("history/no-results", ui::EmptyKind::List, &icons::SEARCH, &title, hint, clear)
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
    s.history_ui.selected = Some(new_sha);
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

/// 3pt separator dot for meta lines.
fn dot() -> El {
    rune::el().size(4.0, 4.0).radius(2.0).fill(colors().fg_faint)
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

/// An unpushed commit selected (shows "Undo commit").
pub fn scene_unpushed(s: &mut State) {
    s.route = Route::History;
    s.history_ui.selected = s.commits.iter().find(|c| c.unpushed).map(|c| c.sha.clone());
}

/// A pushed commit with a description selected.
pub fn scene_pushed(s: &mut State) {
    s.route = Route::History;
    s.history_ui.selected = s.commits.iter().find(|c| !c.unpushed && !c.description.is_empty()).map(|c| c.sha.clone());
}

/// The revert confirmation dialog open.
pub fn scene_revert_dialog(s: &mut State) {
    scene_pushed(s);
    s.history_ui.confirm_revert = s.history_ui.selected.clone();
}
