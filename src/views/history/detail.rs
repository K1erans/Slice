//! An open History commit: a slim strip with its details, message and actions, then the
//! changed files beside their diffs, and the revert confirmation dialog. The title, Back and
//! newer / older sit in the toolbar (`history::toolbar_lead`).

use std::borrow::Cow;
use std::collections::HashMap;
use std::rc::Rc;

use rune::{El, GrowthSpec, Key, KeyEvent, ScrollSpec, Tx, col, row, spacer, text};
use rune_kit::{Button, ButtonVariant, ControlSize, CopyButton, Kit};

use super::{ask_revert, revert, undo};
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

/// Changed-file list beside the diffs.
const FILES_W: f32 = 220.0;
/// A message longer than this (or than two lines) starts clamped to two lines.
const LONG_MESSAGE: usize = 160;

/// The open commit's strip, then its files and diffs (or why they are not shown yet).
pub fn view(s: &State, c: &Commit, k: &Kit, layer: &mut Vec<El>) -> El {
    revert_dialog(s, k, layer);
    // A local repository loads each patch on demand; its tip arrives with the snapshot.
    let tip = s.commits.first().is_some_and(|t| t.sha == c.sha);
    let pending = if s.is_local() && !tip {
        match s.local.patch_status(&c.sha) {
            None => Some(empty("Loading commit…", "Reading the patch from Git.")),
            Some(Err(_)) => Some(empty("Cannot load this patch", "Refresh the repository to retry.")),
            Some(Ok(())) => None,
        }
    } else {
        None
    };
    let body = if let Some(pending) = pending {
        pending
    } else if c.files.is_empty() {
        empty("No file changes", "This commit records no changes to files.")
    } else {
        // Match Git's numstat by destination path, independent of patch order.
        let stats: HashMap<_, _> = c.stats.iter().flatten()
            .map(|f| (f.path.as_str(), (f.additions, f.deletions)))
            .collect();
        let counts = |f: &FileDiff| {
            stats.get(f.path.as_str()).copied().or_else(|| {
                (!s.is_local()).then(|| (f.additions(), f.deletions()))
            })
        };
        let stream_files: Vec<diff::stream::StreamFile<'_>> = c
            .files
            .iter()
            .map(|f| {
                let id = section_id(c, f);
                let key = format!("history/file/{id}");
                let open = !s.history_ui.collapsed.contains(&id);
                let toggle_id = id;
                let on_toggle: Rc<dyn Fn(&mut State)> = Rc::new(move |s: &mut State| {
                    let expanded = s.history_ui.collapsed.remove(&toggle_id);
                    if !expanded {
                        s.history_ui.collapsed.insert(toggle_id.clone());
                    }
                    crate::profiler::event(
                        crate::profiler::FlowCategory::Action,
                        "history::toggle_file",
                        format!("{toggle_id} -> {}", if expanded { "expanded" } else { "collapsed" }),
                    );
                });
                diff::stream::StreamFile {
                    card_key: key.clone(),
                    body_key: format!("{key}/diff"),
                    diff: f,
                    counts: counts(f),
                    open,
                    on_toggle: Some(on_toggle),
                    comments: None,
                    empty_note: None,
                }
            })
            .collect();
        let sections = crate::profiler::view_span("history::file_sections", || {
            diff::stream::stream(
                s,
                &format!("history/files-stream/{}", c.sha),
                stream_files,
                s.diff_mode,
                16.0,
                12.0,
                32.0,
                &c.sha,
            )
        });
        // One file needs no list beside it: its diff keeps the width.
        let files = (c.files.len() > 1).then(|| {
            crate::profiler::view_span("history::files_pane", || {
                rune::memo(
                    "history/files",
                    (&c.sha, c.files.len(), c.stats.is_some(), crate::theme::generation()),
                    || files_pane(s, c, k, counts),
                )
            })
        });
        row().key("history/detail-body").w_full().grow(1.0).min_h(0.0).children(files).child(
            col()
                .key("history/detail-scroll")
                .grow(1.0)
                .min_w(0.0)
                .h_full()
                .min_h(0.0)
                .scroll(ScrollSpec::default())
                .child(sections),
        )
    };
    col()
        .key("history/detail")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(crate::profiler::view_span("history::strip", || strip(s, c, k)))
        .child(body)
}

/// "N changed files  +a −d" over one virtualized row per file; a row scrolls to its diff.
fn files_pane(
    s: &State,
    c: &Commit,
    k: &Kit,
    counts: impl Fn(&FileDiff) -> Option<(usize, usize)>,
) -> El {
    struct FileRow {
        id: String,
        key: String,
        path: String,
        name: String,
        dir: String,
        counts: Option<(usize, usize)>,
    }

    const FILE_ROW_H: f32 = 54.0;
    let m = colors();
    let n = c.files.len();
    let head = ui::list_header("history/files-head").child(
        col()
            .child(ui::eyebrow(&format!("{n} changed {}", if n == 1 { "file" } else { "files" })))
            .children(super::rows::totals(s, c).map(|(adds, dels, _)| diff::stats(adds, dels))),
    );
    let items: Rc<Vec<FileRow>> = Rc::new(
        c.files
            .iter()
            .map(|f| {
                let (dir, name) = f.path.rsplit_once('/').unwrap_or(("Repository root", f.path.as_str()));
                let id = section_id(c, f);
                let key = format!("history/files/{id}");
                FileRow {
                    id,
                    key,
                    path: f.path.clone(),
                    name: name.to_owned(),
                    dir: dir.to_owned(),
                    counts: counts(f),
                }
            })
            .collect(),
    );
    let key_items = Rc::clone(&items);
    let build_items = Rc::clone(&items);
    let nav_items = Rc::clone(&items);
    let kit = k.clone();
    let version = (c.sha.clone(), n, c.stats.is_some(), crate::theme::generation());
    let body = ui::pages_listbox("history/file-list", "Changed files")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .px(8.0)
        .py(8.0)
        .scroll(ScrollSpec::default())
        .child(
            col()
                .key("history/file-list/rows")
                .w_full()
                .min_w(0.0)
                .gap(2.0)
                .growth(GrowthSpec::default())
                .virtual_rows(
                    n,
                    FILE_ROW_H,
                    move |_s: &State, i: usize| Cow::Owned(key_items[i].key.clone()),
                    move |_s: &State, i: usize| {
                        let m = colors();
                        let item = &build_items[i];
                        let id = item.id.clone();
                        let nav = Rc::clone(&nav_items);
                        let names = col()
                            .grow(1.0)
                            .min_w(0.0)
                            .child(text(item.name.clone()).font(ty::LABEL_MEDIUM).color(m.fg).truncate())
                            .child(text(item.dir.clone()).font(ty::META).color(m.fg_muted).truncate_head());
                        ui::list_row(item.key.clone(), item.path.clone(), false, &kit)
                            .h(FILE_ROW_H)
                            .child(
                                row()
                                    .w_full()
                                    .gap(8.0)
                                    .center_y()
                                    .child(names)
                                    .children(item.counts.map(|(adds, dels)| diff::stats(adds, dels))),
                            )
                            .on_key(move |s: &mut State, ev: &KeyEvent, tx: &mut Tx| {
                                if ev.mods.cmd || ev.mods.ctrl || ev.mods.alt || nav.is_empty() {
                                    return false;
                                }
                                let next = match ev.key {
                                    Key::Home => 0,
                                    Key::End => nav.len() - 1,
                                    Key::Up => (i + nav.len() - 1) % nav.len(),
                                    Key::Down => (i + 1) % nav.len(),
                                    Key::PageUp => i.saturating_sub(10),
                                    Key::PageDown => (i + 10).min(nav.len() - 1),
                                    _ => return false,
                                };
                                let next_item = &nav[next];
                                s.history_ui.collapsed.remove(&next_item.id);
                                tx.scroll_into_view(format!("history/file/{}", next_item.id));
                                tx.scroll_into_view(next_item.key.clone());
                                tx.focus_when_shown(next_item.key.clone(), true);
                                true
                            })
                            .on_press(move |s: &mut State, tx: &mut Tx| {
                                s.history_ui.collapsed.remove(&id);
                                tx.scroll_into_view(format!("history/file/{id}"));
                            })
                    },
                )
                .virtual_row_heights(|_s: &State, _i: usize| Some(FILE_ROW_H))
                .virtual_rows_version(version)
                .virtual_overscan(0.75, 0.35),
        );
    col()
        .key("history/files")
        .w(FILES_W)
        .h_full()
        .min_h(0.0)
        .fill(m.pane)
        .border_sides([0.0, 1.0, 0.0, 0.0], m.border)
        .child(head)
        .child(body)
}

fn section_id(c: &Commit, f: &FileDiff) -> String {
    format!("{}:{}", c.sha, f.path)
}

/// Author, age, push state, tags and the full SHA with Undo / Revert on the right, over the
/// message (two lines, with More for the rest).
fn strip(s: &State, c: &Commit, k: &Kit) -> El {
    let m = colors();
    let unpushed = s.is_unpushed(c);
    let can_undo = unpushed && (!s.is_local() || s.local.target.as_ref().is_some_and(|t| !t.detached && t.head == c.sha));
    let mut meta = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .flex_wrap()
        .child(ui::avatar(&c.author_initials, 20.0, true))
        .child(text(c.author.clone()).font(ty::LABEL_MEDIUM).color(m.fg))
        .child(ui::meta_dot())
        .child(text(c.age.clone()).font(ty::LABEL).color(m.fg_muted));
    if unpushed {
        meta = meta.child(ui::meta_dot()).child(ui::unpushed_label());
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
        .child(text(c.sha.clone()).font(ty::LABEL_MONO).color(m.fg_muted).selectable(true))
        .child(
            CopyButton::new(c.sha.clone())
                .label("Copy full SHA")
                .control_size(ControlSize::Small)
                .on_copy(|s: &mut State, tx: &mut Tx| s.toast("Copied full SHA", false, tx))
                .build(k)
                .key("history/copy-sha-icon"),
        );
    meta = meta.child(ui::meta_dot()).child(sha).child(spacer()).child(actions(c, can_undo, k));

    let mut strip = col()
        .key(format!("history/detail/{}", c.sha))
        .w_full()
        .px(20.0)
        .py(10.0)
        .gap(4.0)
        .fill(m.pane)
        .border_sides([0.0, 0.0, 1.0, 0.0], m.border)
        .child(meta);
    if !c.description.is_empty() {
        let long = c.description.len() > LONG_MESSAGE || c.description.lines().count() > 2;
        let full = s.history_ui.full_message;
        let message = |t: String| text(t).font(ty::LABEL).color(m.fg_muted).selectable(true);
        let message = if !long {
            message(c.description.clone()).wrap()
        } else if full {
            // The diff keeps most of the window: a long message scrolls inside the strip.
            col().key("history/message").w_full().max_h(200.0).scroll(ScrollSpec::default()).child(message(c.description.clone()).wrap())
        } else {
            // Clamped, the paragraphs run together so both lines carry text.
            message(c.description.split_whitespace().collect::<Vec<_>>().join(" ")).max_lines(2)
        };
        let mut line = row().w_full().max_w(size::READING_W + 80.0).gap(8.0).items_end().child(col().grow(1.0).min_w(0.0).child(message));
        if long {
            line = line.child(
                Button::new(if full { "Less" } else { "More" })
                    .variant(ButtonVariant::Ghost)
                    .control_size(ControlSize::Small)
                    .help(if full { "Show less of the message" } else { "Show the whole message" })
                    .on_press(|s: &mut State| s.history_ui.full_message ^= true)
                    .build(k)
                    .key("history/full-message"),
            );
        }
        strip = strip.child(line);
    }
    strip
}

/// Undo (the unpushed tip only) and Revert. Nothing here is the "next action", so no primary
/// button; when both show, Undo leads and Revert is Ghost. (Copy SHA sits next to the SHA.)
fn actions(c: &Commit, can_undo: bool, k: &Kit) -> El {
    let mut r = row().gap(4.0).center_y();
    if can_undo {
        let sha = c.sha.clone();
        r = r.child(
            Button::new("Undo commit")
                .icon(&icons::UNDO_2)
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut State, tx: &mut Tx| undo(s, &sha, tx))
                .build(k)
                .key("history/undo"),
        );
    }
    let sha = c.sha.clone();
    r.child(
        Button::new("Revert")
            .icon(&icons::ROTATE_CCW)
            .control_size(ControlSize::Small)
            .variant(if can_undo { ButtonVariant::Ghost } else { ButtonVariant::Neutral })
            .help("Revert this commit: a new commit that undoes it")
            .on_press(move |s: &mut State| ask_revert(s, &sha))
            .build(k)
            .key("history/revert"),
    )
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
