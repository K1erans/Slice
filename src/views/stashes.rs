//! Stashes (Route::Stashes): `stash@{n}` rows in the middle list, the selected
//! stash's message, branch, age and file diffs in the detail pane.
use rune::{El, ScrollSpec, Tx, col, row, spacer, text};
use rune_kit::{Button, ButtonVariant, Dialog, Divider, Kit};

use crate::icons;
use crate::local::{self, Action};
use crate::state::*;
use crate::theme::{colors, size, ty};
use crate::ui;
use crate::views::diff;

/// View-local state for this area (embedded in `State`).
#[derive(Default)]
pub struct StashesUi {
    /// `Stash::index` of the selected stash; `None` selects the newest.
    pub selected: Option<usize>,
    /// `Stash::index` awaiting the "Drop stash" confirmation.
    pub confirm_drop: Option<usize>,
    /// Apply (`false`) or Pop (`true`) of `Stash::index` waiting for "Replace your changes?",
    /// because the stash touches files that already have local changes.
    pub confirm_overwrite: Option<(usize, bool)>,
}

/// Position in `s.stashes` of the selected stash, falling back to the first.
fn selected(s: &State) -> Option<usize> {
    let sel = s.stashes_ui.selected;
    s.stashes.iter().position(|st| Some(st.index) == sel).or(if s.stashes.is_empty() { None } else { Some(0) })
}

fn name(index: usize) -> String {
    format!("stash@{{{index}}}")
}

/// A stash's message without git's "WIP on <branch>: " / "On <branch>: " prefix: the
/// branch is shown on its own, so the title is the part that tells stashes apart.
pub fn stash_title(st: &Stash) -> &str {
    for prefix in [format!("WIP on {}: ", st.branch), format!("On {}: ", st.branch)] {
        if let Some(rest) = st.message.strip_prefix(prefix.as_str()) {
            return rest;
        }
    }
    &st.message
}

fn files_label(n: usize) -> String {
    if n == 1 { "1 file".into() } else { format!("{n} files") }
}

pub fn view(s: &State, k: &Kit, layer: &mut Vec<El>) -> El {
    drop_dialog(s, k, layer);
    overwrite_dialog(s, k, layer);
    let m = colors();
    let sel = selected(s);
    let list = col()
        .key("stashes/list-pane")
        .w(size::LIST_W)
        .h_full()
        .min_h(0.0)
        .fill(m.pane)
        .border_sides([0.0, 1.0, 0.0, 0.0], m.border)
        .child(list_header(s))
        .child(stash_list(s, sel, k));
    let detail = match sel {
        Some(i) => detail(s, &s.stashes[i], k),
        None => empty(k),
    };
    row().key("stashes").grow(1.0).h_full().min_h(0.0).child(list).child(detail)
}

// ---------------------------------------------------------------------------
// Middle list

fn list_header(s: &State) -> El {
    let n = s.stashes.len();
    let label = match n {
        0 => "No stashes".to_owned(),
        1 => "1 stash".to_owned(),
        n => format!("{n} stashes"),
    };
    ui::list_header("stashes/header").child(text(label).font(ty::LABEL_MEDIUM).color(colors().fg))
}

fn stash_list(s: &State, sel: Option<usize>, k: &Kit) -> El {
    let rows: Vec<El> = s.stashes.iter().enumerate().map(|(i, st)| stash_row(st, Some(i) == sel, k)).collect();
    ui::list_body("stashes/list", "Stashes").children(rows)
}

/// Two-line row: message / `stash@{n}` · branch · age.
fn stash_row(st: &Stash, selected: bool, k: &Kit) -> El {
    let m = colors();
    let index = st.index;
    let bottom = row()
        .w_full()
        .gap(6.0)
        .center_y()
        .child(text(name(st.index)).font(ty::META_MONO).color(m.fg_muted))
        .child(rune::icon(&icons::GIT_BRANCH, 12.0).color(m.fg_muted))
        .child(text(st.branch.clone()).font(ty::META).color(m.fg_muted).truncate().shrink().min_w(0.0))
        .child(spacer())
        .child(text(st.age.clone()).font(ty::META).color(m.fg_muted).nowrap());
    ui::list_option(format!("stashes/stash/{index}"), stash_title(st), selected, k)
        .on_press(move |s: &mut State, tx: &mut Tx| {
            tx.instant();
            s.stashes_ui.selected = Some(index);
        })
        .child(text(stash_title(st).to_owned()).font(ty::LABEL_MEDIUM).color(m.fg).truncate().w_full())
        .child(bottom)
}

// ---------------------------------------------------------------------------
// Detail

fn empty(k: &Kit) -> El {
    let m = colors();
    let action = Button::new("Go to Changes")
        .variant(ButtonVariant::Neutral)
        .on_press(|s: &mut State| s.navigate(Route::Changes))
        .build(k)
        .key("stashes/go-changes");
    col().key("stashes/empty-pane").grow(1.0).min_w(0.0).h_full().fill(m.bg).child(ui::empty_state(
        "stashes/empty",
        ui::EmptyKind::Detail,
        &icons::ARCHIVE,
        "Nothing set aside",
        "Use Stash changes on the Changes page to set work aside without committing it.",
        Some(action),
    ))
}

fn detail(s: &State, st: &Stash, k: &Kit) -> El {
    let m = colors();
    let adds: usize = st.files.iter().map(FileDiff::additions).sum();
    let dels: usize = st.files.iter().map(FileDiff::deletions).sum();
    let mut body = col()
        .key(format!("stashes/detail/{}", st.index))
        .w_full()
        .px(size::DETAIL_PX)
        .pt(size::DETAIL_PT)
        .pb(40.0)
        .gap(16.0)
        .child(header(st))
        .child(actions(st, k))
        .child(Divider::horizontal().build(k))
        .child(
            row()
                .w_full()
                .center_y()
                .child(ui::eyebrow(&preview_label(st)))
                .child(spacer())
                .children((!st.files.is_empty()).then(|| diff::stats(adds, dels))),
        );
    let total_lines: usize = st.files.iter().map(|f| f.unified.lines().count()).sum();
    if total_lines > 400 {
        let stream_files = st
            .files
            .iter()
            .enumerate()
            .map(|(i, f)| diff::stream::StreamFile {
                card_key: format!("stashes/file/{i}"),
                body_key: format!("stashes/file/{i}/diff/body"),
                diff: f,
                counts: Some((f.additions(), f.deletions())),
                open: true,
                on_toggle: None,
                comments: None,
                empty_note: None,
            })
            .collect();
        body = body.child(diff::stream::stream(
            s,
            &format!("stashes/detail/{}/stream", st.index),
            stream_files,
            s.diff_mode,
            0.0,
            0.0,
            0.0,
            st.index,
        ));
    } else {
        for (i, f) in st.files.iter().enumerate() {
            body = body.child(
                col()
                    .key(format!("stashes/file/{i}"))
                    .w_full()
                    .radius(size::RADIUS_LG)
                    .border(1.0, m.border)
                    .fill(m.surface)
                    .clip_rounded(size::RADIUS_LG)
                    .child(diff::file_diff_virtual(s, &format!("stashes/file/{i}/diff"), f, s.diff_mode, k)),
            );
        }
    }
    col()
        .key("stashes/detail")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .min_h(0.0)
        .fill(m.bg)
        .child(col().key("stashes/detail-scroll").w_full().grow(1.0).min_h(0.0).scroll(ScrollSpec::default()).child(body))
}

fn preview_label(st: &Stash) -> String {
    if st.files.is_empty() { "Preview unavailable".into() } else { files_label(st.files.len()) }
}

fn header(st: &Stash) -> El {
    let m = colors();
    let meta = row()
        .w_full()
        .gap(8.0)
        .pt(4.0)
        .center_y()
        .child(rune::icon(&icons::GIT_BRANCH, 14.0).color(m.fg_muted))
        .child(text(st.branch.clone()).font(ty::MONO).color(m.fg).truncate().shrink().min_w(0.0))
        .child(ui::meta_dot())
        .child(text(st.age.clone()).font(ty::LABEL).color(m.fg_muted))
        .child(ui::meta_dot())
        .child(text(preview_label(st)).font(ty::LABEL).color(m.fg_muted));
    col()
        .w_full()
        .gap(6.0)
        .child(text(name(st.index)).font(ty::MONO).color(m.fg_muted))
        .child(text(stash_title(st).to_owned()).font(ty::TITLE).color(m.fg).wrap().w_full())
        .child(meta)
}

/// Apply / Pop / Drop. All secondary: a stash is never waiting on the user.
fn actions(st: &Stash, k: &Kit) -> El {
    let index = st.index;
    row()
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .center_y()
        .child(
            Button::new("Pop")
                .icon(&icons::ARCHIVE_RESTORE)
                .help("Apply this stash to Changes and drop it")
                .on_press(move |s: &mut State, tx: &mut Tx| request(s, index, true, tx))
                .build(k)
                .key("stashes/pop"),
        )
        .child(
            Button::new("Apply")
                .icon(&icons::COPY)
                .help("Apply this stash to Changes and keep it")
                .on_press(move |s: &mut State, tx: &mut Tx| request(s, index, false, tx))
                .build(k)
                .key("stashes/apply"),
        )
        .child(spacer())
        .child(
            Button::new("Drop…")
                .variant(ButtonVariant::Ghost)
                .icon(&icons::TRASH_2)
                .on_press(move |s: &mut State| s.stashes_ui.confirm_drop = Some(index))
                .build(k)
                .key("stashes/drop"),
        )
}

fn drop_dialog(s: &State, k: &Kit, layer: &mut Vec<El>) {
    let Some(index) = s.stashes_ui.confirm_drop else { return };
    let Some(st) = s.stashes.iter().find(|st| st.index == index) else { return };
    let close = |s: &mut State| s.stashes_ui.confirm_drop = None;
    let footer = row()
        .gap(8.0)
        .child(Button::new("Cancel").variant(ButtonVariant::Ghost).on_press(close).build(k).key("stashes/drop/cancel"))
        .child(
            Button::new("Drop stash")
                .variant(ButtonVariant::Danger)
                .on_press(move |s: &mut State, tx: &mut Tx| drop_stash(s, index, tx))
                .build(k)
                .key("stashes/drop/confirm"),
        );
    Dialog::new("stashes/drop-dialog", format!("Drop {}?", name(index)))
        .description(if s.is_local() {
            format!("“{}” and all its files will be deleted. This cannot be undone.", stash_title(st))
        } else {
            format!("“{}” and its {} will be deleted. This cannot be undone.", stash_title(st), files_label(st.files.len()))
        })
        .width(440.0)
        .fit()
        .open(true)
        .on_close(close)
        .footer(footer)
        .build(k, layer);
}

/// "Replace your changes to …?" before Apply / Pop overwrites files with local changes.
fn overwrite_dialog(s: &State, k: &Kit, layer: &mut Vec<El>) {
    let Some((index, pop_it)) = s.stashes_ui.confirm_overwrite else { return };
    let Some(st) = s.stashes.iter().find(|st| st.index == index) else { return };
    let clash = overlapping(s, st);
    let close = |s: &mut State| s.stashes_ui.confirm_overwrite = None;
    let verb = if pop_it { "Pop" } else { "Apply" };
    let footer = row()
        .gap(8.0)
        .child(Button::new("Cancel").variant(ButtonVariant::Ghost).on_press(close).build(k).key("stashes/overwrite/cancel"))
        .child(
            Button::new(format!("Replace and {}", verb.to_lowercase()))
                .variant(ButtonVariant::Danger)
                .on_press(move |s: &mut State, tx: &mut Tx| {
                    s.stashes_ui.confirm_overwrite = None;
                    if pop_it { pop(s, index, tx) } else { apply(s, index, tx) }
                })
                .build(k)
                .key("stashes/overwrite/confirm"),
        );
    let files = match clash.as_slice() {
        [one] => one.clone(),
        [first, rest @ ..] => format!("{first} and {} more", rest.len()),
        [] => String::new(),
    };
    Dialog::new("stashes/overwrite-dialog", format!("Replace your changes to {files}?"))
        .description(format!(
            "{} {} replaces the local changes to {} with the stashed version. Your current edits to {} are lost.",
            if pop_it { "Popping" } else { "Applying" },
            name(index),
            files,
            if clash.len() == 1 { "it" } else { "them" },
        ))
        .width(440.0)
        .fit()
        .open(true)
        .on_close(close)
        .footer(footer)
        .build(k, layer);
}

/// Paths in `st` that already have local changes.
fn overlapping(s: &State, st: &Stash) -> Vec<String> {
    st.files.iter().filter(|f| s.changes.iter().any(|c| c.path == f.path)).map(|f| f.path.clone()).collect()
}

/// Apply or Pop, asking first when it would overwrite local changes.
fn request(s: &mut State, index: usize, pop_it: bool, tx: &mut Tx) {
    let Some(st) = s.stashes.iter().find(|st| st.index == index) else { return };
    if !s.is_local() && !overlapping(s, st).is_empty() {
        s.stashes_ui.confirm_overwrite = Some((index, pop_it));
    } else if pop_it {
        pop(s, index, tx);
    } else {
        apply(s, index, tx);
    }
}

// ---------------------------------------------------------------------------
// Actions (mock)

/// Renumber `stash@{n}` after inserting or removing one, keeping the selection on
/// the same stash where it still exists.
fn reindex(s: &mut State, selected_pos: Option<usize>) {
    for (i, st) in s.stashes.iter_mut().enumerate() {
        st.index = i;
    }
    s.stashes_ui.selected = selected_pos.filter(|&p| p < s.stashes.len());
}

/// Copy a stash's files into Changes (included), replacing a file already there.
fn copy_into_changes(s: &mut State, pos: usize) -> usize {
    let files = s.stashes[pos].files.clone();
    let n = files.len();
    for f in files {
        let status = if f.unified.starts_with("@@ -0,0 ") { FileStatus::Added } else { FileStatus::Modified };
        match s.changes.iter_mut().find(|c| c.path == f.path) {
            Some(c) => {
                c.diff = f;
                c.included = true;
            }
            None => s.changes.push(ChangedFile { path: f.path.clone(), status, included: true, diff: f }),
        }
    }
    n
}

/// Apply: the stash's files land in Changes; the stash stays.
pub fn apply(s: &mut State, index: usize, tx: &mut Tx) {
    let Some(pos) = s.stashes.iter().position(|st| st.index == index) else { return };
    if s.is_local() {
        return local::dispatch(s, Action::Apply(index), tx);
    }
    let n = copy_into_changes(s, pos);
    s.toast(format!("Applied {} · {} in Changes", name(index), files_label(n)), false, tx);
}

/// Pop: apply, then drop the stash.
pub fn pop(s: &mut State, index: usize, tx: &mut Tx) {
    if s.is_local() {
        let message = format!("Restore the files and index from {} and remove the stash on success?", name(index));
        return local::confirm(s, Action::Pop(index), message);
    }
    let Some(pos) = s.stashes.iter().position(|st| st.index == index) else { return };
    let n = copy_into_changes(s, pos);
    s.stashes.remove(pos);
    reindex(s, Some(pos.min(s.stashes.len().saturating_sub(1))));
    s.toast(format!("Popped {} · {} in Changes", name(index), files_label(n)), false, tx);
}

/// Confirmed Drop: delete the stash.
fn drop_stash(s: &mut State, index: usize, tx: &mut Tx) {
    s.stashes_ui.confirm_drop = None;
    if s.is_local() {
        return local::dispatch(s, Action::Drop(index), tx);
    }
    let Some(pos) = s.stashes.iter().position(|st| st.index == index) else { return };
    s.stashes.remove(pos);
    reindex(s, Some(pos.min(s.stashes.len().saturating_sub(1))));
    s.toast(format!("Dropped {}", name(index)), false, tx);
}

/// "Stash changes" (Changes page): move every working-tree change into a new
/// `stash@{0}` ("WIP on <branch>: <first file> …") and renumber the others.
pub fn stash_changes(s: &mut State, tx: &mut Tx) {
    if s.changes.is_empty() {
        s.toast("No local changes to stash", false, tx);
        return;
    }
    if s.is_local() {
        return local::dispatch(s, Action::Stash, tx);
    }
    let changes = std::mem::take(&mut s.changes);
    let n = changes.len();
    let first = changes[0].path.rsplit('/').next().unwrap_or(&changes[0].path).to_owned();
    let summary = match n {
        1 => first,
        2 => format!("{first} and 1 more file"),
        n => format!("{first} and {} more files", n - 1),
    };
    let branch = s.branch().name.clone();
    s.stashes.insert(
        0,
        Stash {
            index: 0,
            message: format!("WIP on {branch}: {summary}"),
            branch,
            age: "just now".into(),
            files: changes.into_iter().map(|c| c.diff).collect(),
        },
    );
    reindex(s, Some(0));
    s.changes_ui.selected = None;
    s.toast(format!("Stashed {} as stash@{{0}}", files_label(n)), false, tx);
}

// ---------------------------------------------------------------------------
// Headless scenes (registered in `app::SCENES`)

/// The second stash (two files) selected.
pub fn scene_selected(s: &mut State) {
    s.route = Route::Stashes;
    s.stashes_ui.selected = Some(1);
}

/// No stashes: the empty state.
pub fn scene_empty(s: &mut State) {
    s.route = Route::Stashes;
    s.stashes.clear();
}

/// The "Drop stash@{1}?" confirmation.
pub fn scene_drop_dialog(s: &mut State) {
    scene_selected(s);
    s.stashes_ui.confirm_drop = Some(1);
}

#[cfg(test)]
mod tests {
    use rune::{App, Env, Runtime};

    use crate::state::{Route, State};

    fn app() -> Runtime<State> {
        let mut rt = App::new(crate::spec()).headless_runtime((1440.0, 900.0), Env::new(true, 1.0));
        rt.frame(0.0);
        rt
    }

    fn run(rt: &mut Runtime<State>, secs: f64) {
        for _ in 0..(secs * 60.0).ceil() as usize {
            rt.frame(1.0 / 60.0);
        }
    }

    #[test]
    fn pop_moves_files_into_changes() {
        let mut rt = app();
        rt.state.changes.clear();
        super::scene_selected(&mut rt.state);
        run(&mut rt, 0.2);
        let n = rt.state.stashes.len();
        let paths: Vec<String> = rt.state.stashes[1].files.iter().map(|f| f.path.clone()).collect();
        rt.click("stashes/pop");
        run(&mut rt, 0.2);
        let s = &rt.state;
        assert_eq!(s.stashes.len(), n - 1, "the stash was dropped");
        assert!(paths.iter().all(|p| s.changes.iter().any(|c| &c.path == p && c.included)));
        assert!(s.stashes.iter().enumerate().all(|(i, st)| st.index == i), "re-indexed");
        assert!(!s.toasts.is_empty());
    }

    #[test]
    fn apply_keeps_the_stash_and_drop_confirms() {
        let mut rt = app();
        super::scene_selected(&mut rt.state);
        run(&mut rt, 0.2);
        let n = rt.state.stashes.len();
        let changes = rt.state.changes.len();
        rt.click("stashes/apply");
        run(&mut rt, 0.3);
        // stash@{1} touches .env.example, which has local changes: confirm first.
        assert!(rt.state.stashes_ui.confirm_overwrite.is_some(), "asks before replacing local changes");
        assert_eq!(rt.state.changes.len(), changes);
        rt.click("stashes/overwrite/confirm");
        run(&mut rt, 0.3);
        assert!(rt.state.stashes_ui.confirm_overwrite.is_none());
        assert_eq!(rt.state.stashes.len(), n);
        rt.click("stashes/drop");
        run(&mut rt, 0.3);
        rt.click("stashes/drop/confirm");
        run(&mut rt, 0.3);
        assert_eq!(rt.state.stashes.len(), n - 1);
    }

    #[test]
    fn stash_changes_empties_changes() {
        let mut rt = app();
        rt.state.route = Route::Changes;
        run(&mut rt, 0.1);
        let (n, files) = (rt.state.stashes.len(), rt.state.changes.len());
        assert!(files > 0);
        rt.click("changes/stash");
        run(&mut rt, 0.2);
        let s = &rt.state;
        assert!(s.changes.is_empty());
        assert_eq!(s.stashes.len(), n + 1);
        assert_eq!(s.stashes[0].index, 0);
        assert_eq!(s.stashes[0].files.len(), files);
        assert!(s.stashes[0].message.starts_with(&format!("WIP on {}: ", s.branch().name)));
        assert_eq!(s.stashes[1].index, 1);
    }
}
