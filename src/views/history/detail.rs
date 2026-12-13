//! History detail pane: commit header, actions, changed files with diffs, and
//! the revert confirmation dialog.

use rune::{El, ScrollSpec, Tx, col, el, row, spacer, text};
use rune_kit::{Button, ButtonVariant, Collapsible, ControlSize, CopyButton, Divider, Kit};

use super::{ask_revert, dot, revert, undo};
use crate::icons;
use crate::state::*;
use crate::theme::{colors, size, ty};
use crate::views::diff;
use crate::ui;

/// Centered empty state for the detail pane.
pub fn empty(title: &str, hint: &str) -> El {
    col()
        .key("history/detail-empty")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .fill(colors().bg)
        .child(ui::empty_state("history/detail-empty/body", ui::EmptyKind::Detail, &icons::HISTORY, title, hint, None))
}

pub fn view(s: &State, c: &Commit, k: &Kit, layer: &mut Vec<El>) -> El {
    revert_dialog(s, k, layer);
    let unpushed = s.is_unpushed(c);

    let can_undo = unpushed && (!s.is_local() || s.local.target.as_ref().is_some_and(|t| !t.detached && t.head == c.sha));
    let mut body = col()
        .key(format!("history/detail/{}", c.sha))
        .w_full()
        .px(size::DETAIL_PX)
        .pt(size::DETAIL_PT)
        .pb(40.0)
        .gap(16.0)
        .child(header(c, unpushed, k))
        .child(actions(c, can_undo, k))
        .child(Divider::horizontal().build(k))
        .child(files_header(c));
    for f in &c.files {
        body = body.child(file_section(s, c, f, k));
    }

    col()
        .key("history/detail")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .min_h(0.0)
        .fill(colors().bg)
        .child(col().key("history/detail-scroll").w_full().grow(1.0).min_h(0.0).scroll(ScrollSpec::default()).child(body))
}

/// Summary, description, author line and full SHA with a copy button.
fn header(c: &Commit, unpushed: bool, k: &Kit) -> El {
    let m = colors();
    let mut h = col().w_full().gap(8.0).child(text(c.summary.clone()).font(ty::TITLE).color(m.fg).wrap().selectable(true));
    if !c.description.is_empty() {
        h = h.child(text(c.description.clone()).font(ty::BODY).color(m.fg_muted).wrap().selectable(true));
    }

    let mut meta = row()
        .w_full()
        .gap(8.0)
        .pt(4.0)
        .center_y()
        .flex_wrap()
        .child(ui::avatar(&c.author_initials, 20.0, true))
        .child(text(c.author.clone()).font(ty::LABEL_MEDIUM).color(m.fg))
        .child(dot())
        .child(text(c.age.clone()).font(ty::LABEL).color(m.fg_muted));
    if unpushed {
        meta = meta.child(dot()).child(ui::unpushed_label());
    }
    for tag in &c.tags {
        meta = meta.child(
            row()
                .gap(4.0)
                .center_y()
                .child(rune::icon(&icons::TAG, 12.0).color(m.fg_muted))
                .child(text(tag.clone()).font(ty::META_MONO).color(m.fg_muted)),
        );
    }

    let sha = row()
        .gap(4.0)
        .center_y()
        .child(text(c.sha.clone()).font(ty::MONO).color(m.fg_muted).truncate().selectable(true))
        .child(
            CopyButton::new(c.sha.clone())
                .label("Copy full SHA")
                .control_size(ControlSize::Small)
                .on_copy(|s: &mut State, tx: &mut Tx| s.toast("Copied full SHA", false, tx))
                .build(k)
                .key("history/copy-sha-icon"),
        );

    h.child(meta).child(sha)
}

/// Undo (unpushed only) and Revert. Nothing here is the "next action", so no primary button; when
/// both show, Undo leads and Revert is Ghost. (Copy SHA lives next to the SHA.)
fn actions(c: &Commit, unpushed: bool, k: &Kit) -> El {
    let mut r = row().w_full().gap(8.0).center_y();
    if unpushed {
        let sha = c.sha.clone();
        r = r.child(
            Button::new("Undo commit")
                .icon(&icons::UNDO_2)
                .on_press(move |s: &mut State, tx: &mut Tx| undo(s, &sha, tx))
                .build(k)
                .key("history/undo"),
        );
    }
    let sha = c.sha.clone();
    r.child(
        Button::new("Revert this commit")
            .icon(&icons::ROTATE_CCW)
            .variant(if unpushed { ButtonVariant::Ghost } else { ButtonVariant::Neutral })
            .on_press(move |s: &mut State| ask_revert(s, &sha))
            .build(k)
            .key("history/revert"),
    )
}

/// "N changed files  +a −d" (the totals only when there is more than one file).
fn files_header(c: &Commit) -> El {
    let n = c.files.len();
    let mut r = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(ui::eyebrow(&format!("{n} changed {}", if n == 1 { "file" } else { "files" })))
        .child(spacer());
    if n > 1 {
        let adds: usize = c.files.iter().map(FileDiff::additions).sum();
        let dels: usize = c.files.iter().map(FileDiff::deletions).sum();
        r = r.child(diff::stats(adds, dels));
    }
    r
}

/// One collapsible file section (bordered card) rendering the shared diff's hunks.
fn file_section(s: &State, c: &Commit, f: &FileDiff, k: &Kit) -> El {
    let m = colors();
    let id = format!("{}:{}", c.sha, f.path);
    let key = format!("history/file/{id}");
    let open = !s.history_ui.collapsed.contains(&id);
    let path = f.path.clone();
    let toggle_id = id.clone();
    let mut section = Collapsible::new(f.path.clone(), open)
        .arrow_always()
        .control_size(ControlSize::ExtraLarge)
        .leading(el().w(4.0))
        .leading(ui::icon(&icons::FILE, m.fg_muted))
        .title_with(move |_, _| diff::path_label(&path))
        .trailing(diff::stats(f.additions(), f.deletions()))
        .trailing(el().w(4.0))
        .on_toggle(move |s: &mut State| {
            if !s.history_ui.collapsed.remove(&toggle_id) {
                s.history_ui.collapsed.insert(toggle_id.clone());
            }
        });
    if open {
        section = section.child(
            col()
                .w_full()
                .border_sides([1.0, 0.0, 0.0, 0.0], m.border)
                .child(diff::hunks(s, &format!("{key}/diff"), f, s.diff_mode, k)),
        );
    }
    col()
        .key(key)
        .w_full()
        .radius(size::RADIUS_LG)
        .padding(1.0)
        .border(1.0, m.border)
        .fill(m.surface)
        .clip_rounded(size::RADIUS_LG)
        .child(section.build(k))
}

/// Confirmation before reverting a commit.
fn revert_dialog(s: &State, k: &Kit, layer: &mut Vec<El>) {
    let Some(sha) = s.history_ui.confirm_revert.as_deref() else { return };
    let Some(c) = s.commits.iter().find(|c| c.sha == sha) else { return };
    ui::confirm_dialog("history/revert-dialog", "Revert this commit?", "Revert commit", ui::ConfirmTone::Neutral)
        .description(format!(
            "Creates a new commit on {} that undoes the changes from {} “{}”. Nothing is pushed until you push.",
            s.branch().name,
            c.short_sha(),
            c.summary
        ))
        .on_confirm(revert)
        .build(|s: &mut State| s.history_ui.confirm_revert = None, k, layer);
}
