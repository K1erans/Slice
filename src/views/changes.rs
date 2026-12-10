//! Changes (Route::Changes): the working-tree file list with include checkboxes, a
//! per-file menu (discard / copy path / ignore), the commit box pinned under the list,
//! and the selected file's diff in the detail pane. All mock: committing only moves
//! files from `s.changes` into `s.commits`.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use rune::{El, PointerPress, ScrollSpec, TextEdit, Tx, col, row, text};
use rune_kit::{
    Button, ButtonVariant, ControlSize, Checkbox, IconButton, IconButtonVariant, Kit, Menu, MenuItem, TextArea,
    TextInput,
};

use crate::app::keys;
use crate::icons;
use crate::state::*;
use crate::theme::{mila, size, ty};
use crate::ui;
use crate::views::diff;

/// View-local state for this area (embedded in `State`).
#[derive(Default)]
pub struct ChangesUi {
    /// Path of the file shown in the detail pane (`None`: the first file).
    pub selected: Option<String>,
    /// File whose row menu is open, and the right-click point when opened that way.
    pub menu: Option<(String, Option<PointerPress>)>,
    /// File awaiting the "Discard changes" confirmation.
    pub confirm_discard: Option<String>,
    pub summary: TextEdit,
    pub description: TextEdit,
}

/// The selected file, falling back to the first one.
fn selected(s: &State) -> Option<&ChangedFile> {
    let ui = &s.changes_ui;
    ui.selected.as_ref().and_then(|p| s.changes.iter().find(|c| &c.path == p)).or_else(|| s.changes.first())
}

pub fn view(s: &State, k: &Kit, layer: &mut Vec<El>) -> El {
    discard_dialog(s, k, layer);
    row()
        .key("changes")
        .grow(1.0)
        .h_full()
        .min_h(0.0)
        .min_w(0.0)
        .child(list(s, k, layer))
        .child(detail(s, k))
}

// ---------------------------------------------------------------------------
// Middle list

fn list(s: &State, k: &Kit, layer: &mut Vec<El>) -> El {
    let m = mila();
    let mut content = col()
        .key("changes/list-content")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .min_h(0.0)
        .child(list_header(s, k));
    if s.changes.is_empty() {
        content = content.child(ui::empty_state(
            "changes/files-empty",
            ui::EmptyKind::List,
            &icons::CIRCLE_CHECK,
            "Working tree clean",
            "",
            None,
        ));
    } else {
        let mut files = ui::list_body("changes/files", "Changed files");
        for (i, f) in s.changes.iter().enumerate() {
            files = files.child(file_row(s, i, f, k, layer));
        }
        // The commit box only shows while there is something that could be committed.
        content = content.child(files).child(commit_box(s, k));
    }
    // The right border is its own 1pt strip so the commit box fill can't cover it.
    row()
        .key("changes/list")
        .w(size::LIST_W)
        .h_full()
        .min_h(0.0)
        .fill(m.pane)
        .child(content)
        .child(col().w(1.0).h_full().fill(m.border))
}

fn list_header(s: &State, k: &Kit) -> El {
    let m = mila();
    let n = s.changes.len();
    let included = s.included_count();
    let all = n > 0 && included == n;
    let label = match n {
        0 => "No changes".to_owned(),
        1 => "1 changed file".to_owned(),
        n => format!("{n} changed files"),
    };
    let mut h = ui::list_header("changes/header").pl(16.0).pr(8.0);
    if n > 0 {
        h = h.child(
            Checkbox::new(all)
                .indeterminate(included > 0 && !all)
                .label("Include all files")
                .hide_label()
                .on_toggle(|s: &mut State| {
                    let on = s.included_count() != s.changes.len();
                    s.changes.iter_mut().for_each(|c| c.included = on);
                })
                .build(k)
                .key("changes/select-all"),
        );
    }
    h = h.child(text(label).font(ty::LABEL_MEDIUM).color(if n > 0 { m.fg } else { m.fg_muted }).grow(1.0));
    if n == 0 {
        return h;
    }
    h.child(
        Button::new("Review")
            .icon(&icons::BOOK_OPEN)
            .variant(ButtonVariant::Ghost)
            .control_size(ControlSize::Small)
            .help(format!("Guided review of your changes  {}", keys::REVIEW))
            .on_press(|s: &mut State, tx: &mut Tx| crate::views::review::start(s, crate::guide::ReviewTarget::LocalChanges, tx))
            .build(k)
            .key("changes/review"),
    )
    .child(
        IconButton::new(&icons::ARCHIVE)
            .variant(IconButtonVariant::GhostMuted)
            .control_size(ControlSize::Small)
            .label("Stash changes")
            .on_press(crate::views::stashes::stash_changes)
            .build(k)
            .key("changes/stash"),
    )
}

fn status_icon(status: FileStatus) -> El {
    let m = mila();
    match status {
        FileStatus::Added => ui::icon(&icons::FILE_PLUS, m.success),
        FileStatus::Modified => ui::icon(&icons::FILE_DIFF, m.warning),
        FileStatus::Deleted => ui::icon(&icons::FILE_MINUS, m.danger),
        FileStatus::Renamed => ui::icon(&icons::FILE_PEN, m.fg_muted),
    }
}

fn file_row(s: &State, i: usize, f: &ChangedFile, k: &Kit, layer: &mut Vec<El>) -> El {
    let is_selected = selected(s).is_some_and(|c| c.path == f.path);
    let menu = s.changes_ui.menu.as_ref().filter(|(p, _)| p == &f.path);

    let (p_toggle, p_select, p_menu, p_ctx) = (f.path.clone(), f.path.clone(), f.path.clone(), f.path.clone());
    let ellipsis = IconButton::new(&icons::ELLIPSIS)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .label("File actions")
        .on_press(move |s: &mut State| s.changes_ui.menu = Some((p_menu.clone(), None)))
        .build(k);
    let mut actions = Menu::new(format!("changes/menu/{i}"))
        .trigger(ellipsis)
        .open(menu.is_some())
        .min_width(180.0)
        .on_close(|s: &mut State| s.changes_ui.menu = None);
    if let Some((_, Some(p))) = menu {
        actions = actions.at(p.x, p.y);
    }
    let actions = menu_items(actions, &f.path).build(k, layer);

    let r = row()
        .key(format!("changes/file/{i}"))
        .label(f.path.clone())
        .w_full()
        .h(size::ROW_H + 4.0)
        .pl(8.0)
        .pr(4.0)
        .gap(8.0)
        .items_center()
        .child(
            Checkbox::new(f.included)
                .label(format!("Include {}", f.path))
                .hide_label()
                .on_toggle(move |s: &mut State| {
                    if let Some(c) = s.changes.iter_mut().find(|c| c.path == p_toggle) {
                        c.included = !c.included;
                    }
                })
                .build(k)
                .key(format!("changes/file/{i}/include")),
        )
        .child(status_icon(f.status))
        .child(diff::path_label(&f.path).grow(1.0).shrink().min_w(0.0))
        .child(actions);
    ui::pages_list_option(r, k, is_selected)
        .press_on_return()
        .on_press(move |s: &mut State| s.changes_ui.selected = Some(p_select.clone()))
        .on_secondary_press(move |s: &mut State, p: PointerPress, _tx: &mut Tx| {
            s.changes_ui.selected = Some(p_ctx.clone());
            s.changes_ui.menu = Some((p_ctx.clone(), Some(p)));
        })
}

/// The row menu's items for `path` (shared by the ellipsis and right-click).
fn menu_items(menu: Menu, path: &str) -> Menu {
    let (p_discard, p_copy, p_ignore) = (path.to_owned(), path.to_owned(), path.to_owned());
    menu.item(MenuItem::new("Discard changes…").icon(&icons::TRASH_2).danger(true).on_select_tx(move |s: &mut State, tx: &mut Tx| {
        s.changes_ui.menu = None;
        s.changes_ui.confirm_discard = Some(p_discard.clone());
        // Settings → Git → "Ask before discarding changes" off: discard straight away.
        if !s.settings.confirm_discard {
            discard(s, tx);
        }
    }))
    .separator()
    .item(MenuItem::new("Copy path").icon(&icons::COPY).on_select_tx(move |s: &mut State, tx: &mut Tx| {
        s.changes_ui.menu = None;
        tx.copy(p_copy.clone());
        s.toast(format!("Copied {p_copy}"), false, tx);
    }))
    .item(MenuItem::new("Ignore file").icon(&icons::EYE).on_select_tx(move |s: &mut State, tx: &mut Tx| {
        s.changes_ui.menu = None;
        s.toast(format!("Added {p_ignore} to .gitignore"), false, tx);
    }))
}

fn discard_dialog(s: &State, k: &Kit, layer: &mut Vec<El>) {
    let Some(path) = s.changes_ui.confirm_discard.clone() else { return };
    ui::confirm_dialog("changes/discard", "Discard changes?", "Discard changes", ui::ConfirmTone::Danger)
        .description(format!("Your changes to {path} will be lost. This cannot be undone."))
        .on_confirm(|s: &mut State, tx: &mut Tx| discard(s, tx))
        .build(|s: &mut State| s.changes_ui.confirm_discard = None, k, layer);
}

/// Confirmed "Discard changes": drop the file from the mock working tree.
fn discard(s: &mut State, tx: &mut Tx) {
    let Some(path) = s.changes_ui.confirm_discard.take() else { return };
    s.changes.retain(|c| c.path != path);
    if s.changes_ui.selected.as_deref() == Some(path.as_str()) {
        s.changes_ui.selected = None;
    }
    s.toast(format!("Discarded changes to {path}"), false, tx);
}

// ---------------------------------------------------------------------------
// Commit box

/// Whether the commit button / Ctrl+Enter can commit right now.
fn can_commit(s: &State) -> bool {
    !s.changes_ui.summary.text.trim().is_empty() && s.included_count() > 0 && !identity_missing(s)
}

/// Git needs a name and an email to author a commit (Settings → Git).
fn identity_missing(s: &State) -> bool {
    s.settings.git_name.trim().is_empty() || s.settings.git_email.trim().is_empty()
}


fn commit_box(s: &State, k: &Kit) -> El {
    let m = mila();
    let branch = &s.branch().name;
    let summary = TextInput::new(&s.changes_ui.summary)
        .placeholder("Summary (required)")
        .label("Commit summary")
        .width(None)
        .on_edit(|s: &mut State| &mut s.changes_ui.summary)
        .on_submit(commit)
        .build(k)
        .key("changes/summary");
    let description = TextArea::new(&s.changes_ui.description)
        .placeholder("Description")
        .label("Commit description")
        .width(None)
        .rows(3)
        .on_edit(|s: &mut State| &mut s.changes_ui.description)
        .build(k)
        .key("changes/description");
    let enabled = can_commit(s);
    let button = Button::new(format!("Commit to {branch}"))
        .control_size(ControlSize::Large)
        .shortcut(keys::COMMIT)
        .show_shortcut()
        .disabled(!enabled)
        .on_press(commit);
    // Cherry only when committing is the next action AND it can happen now; until then
    // (no summary, nothing included) it is a plain neutral button.
    let cherry = enabled && s.next_action() == NextAction::Commit;
    let button = ui::cherry_when_actionable(button, cherry, k);
    col()
        .key("changes/commit-box")
        .w_full()
        .padding(16.0)
        .gap(8.0)
        .fill(m.pane)
        .border_sides([1.0, 0.0, 0.0, 0.0], m.border)
        .child(summary)
        .child(description)
        .children(identity_missing(s).then(|| {
            // Inline, next to the button it blocks.
            text("Set your name and email in Settings → Git to commit.")
                .key("changes/identity-hint")
                .font(crate::theme::ty::META)
                .color(m.warning)
                .wrap()
                .w_full()
        }))
        .child(button.key("changes/commit").w_full())
}

/// Ctrl+Enter / the commit button: commit the included changes (mock).
pub fn commit(s: &mut State, tx: &mut Tx) {
    if !can_commit(s) {
        return;
    }
    let summary = s.changes_ui.summary.text.trim().to_owned();
    let description = s.changes_ui.description.text.trim().to_owned();
    let (included, kept): (Vec<ChangedFile>, Vec<ChangedFile>) =
        std::mem::take(&mut s.changes).into_iter().partition(|c| c.included);
    s.changes = kept;
    let n = included.len();
    let sha = mock_sha(&summary, tx.clock(), s.commits.len());
    s.commits.insert(
        0,
        Commit {
            sha,
            summary,
            description,
            author: s.account.login.clone(),
            author_initials: s.account.initials.clone(),
            age: "just now".into(),
            unpushed: true,
            tags: Vec::new(),
            files: included.into_iter().map(|c| c.diff).collect(),
        },
    );
    s.branch_mut().ahead += 1;
    s.changes_ui.summary.clear();
    s.changes_ui.description.clear();
    if s.changes_ui.selected.as_ref().is_some_and(|p| !s.changes.iter().any(|c| &c.path == p)) {
        s.changes_ui.selected = None;
    }
    let files = if n == 1 { "1 file".to_owned() } else { format!("{n} files") };
    s.toast(format!("Committed {files}"), false, tx);
}

/// A random-looking 40-char hex SHA derived from the commit's content and time.
fn mock_sha(summary: &str, clock: f64, salt: usize) -> String {
    (0..5u64)
        .map(|i| {
            let mut h = DefaultHasher::new();
            (summary, clock.to_bits(), salt, i).hash(&mut h);
            format!("{:08x}", h.finish() as u32)
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Detail

fn detail(s: &State, k: &Kit) -> El {
    let m = mila();
    let frame = col().key("changes/detail").grow(1.0).min_w(0.0).h_full().min_h(0.0).fill(m.bg);
    let Some(f) = selected(s) else {
        let (title, hint) = empty_copy(s);
        return frame.child(ui::empty_state("changes/empty", ui::EmptyKind::Detail, &icons::CIRCLE_CHECK, &title, &hint, None));
    };
    frame.child(
        col()
            .key("changes/diff-scroll")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .scroll(ScrollSpec::default())
            .child(diff::file_diff(s, "changes/diff", &f.diff, s.diff_mode, k)),
    )
}

/// The empty detail's copy, from the one next-action source.
fn empty_copy(s: &State) -> (String, String) {
    let commits = |n: usize| if n == 1 { "1 commit".to_owned() } else { format!("{n} commits") };
    match s.next_action() {
        NextAction::Push(n) => (
            "No local changes".into(),
            format!("{} {} ready to push to origin.", commits(n), if n == 1 { "is" } else { "are" }),
        ),
        NextAction::Pull(n) => (
            "No local changes".into(),
            format!("Origin has {} you don't have yet. Pull to catch up.", commits(n)),
        ),
        NextAction::Publish => ("No local changes".into(), format!("{} isn't on origin yet. Publish it to share it.", s.branch().name)),
        NextAction::CreatePr => (
            "No local changes".into(),
            "Everything is pushed. Open a pull request from the branch overview to get it reviewed.".into(),
        ),
        _ => ("No local changes".into(), "Your working tree matches the last commit. Switch branch or fetch origin to pick up new work.".into()),
    }
}

// ---------------------------------------------------------------------------
// Headless scenes (`app::SCENES`)

/// No uncommitted changes: empty list and detail empty state.
pub fn scene_empty(s: &mut State) {
    s.route = Route::Changes;
    s.changes.clear();
}

/// The second file selected with its row menu open.
pub fn scene_menu(s: &mut State) {
    s.route = Route::Changes;
    let path = s.changes[1].path.clone();
    s.changes_ui.selected = Some(path.clone());
    s.changes_ui.menu = Some((path, None));
}

/// The "Discard changes?" confirmation for the second file.
pub fn scene_discard_dialog(s: &mut State) {
    s.route = Route::Changes;
    s.changes_ui.confirm_discard = Some(s.changes[1].path.clone());
}

/// A summary typed, so the cherry commit button is enabled.
pub fn scene_commit_ready(s: &mut State) {
    s.route = Route::Changes;
    s.changes_ui.summary = TextEdit::new("Make ledger timeouts configurable");
}

/// The added test file in split mode (one-sided split rows).
pub fn scene_split(s: &mut State) {
    s.route = Route::Changes;
    s.diff_mode = DiffMode::Split;
    s.changes_ui.selected = Some(s.changes[1].path.clone());
}
