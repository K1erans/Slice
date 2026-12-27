//! Reuse the inbox column for file navigation while reading the patch.
use std::borrow::Cow;
use std::hash::{Hash, Hasher};
use std::rc::Rc;

use super::{PrTab, PullRequestsUi, progress};
use crate::state::*;
use crate::theme::{colors, size, ty};
use crate::{icons, ui};
use rune::{El, GrowthSpec, Key, KeyEvent, ScrollSpec, Tx, col, row, spacer, text};
use rune_kit::{Button, ButtonVariant, Checkbox, Kit, TextInput};

const DIR_ROW_H: f32 = 32.0;
const FILE_ROW_H: f32 = 34.0;

enum FileListItem {
    Dir {
        key: String,
        label: String,
    },
    File {
        file_idx: usize,
        key: String,
        path: String,
        name: String,
        adds: usize,
        dels: usize,
        viewed: bool,
        selected: bool,
        has_notes: bool,
    },
}

impl FileListItem {
    fn key(&self) -> &str {
        match self {
            Self::Dir { key, .. } | Self::File { key, .. } => key,
        }
    }

    fn height(&self) -> f32 {
        match self {
            Self::Dir { .. } => DIR_ROW_H,
            Self::File { .. } => FILE_ROW_H,
        }
    }
}

pub(super) fn matches(ui: &PullRequestsUi, n: u32, f: &FileDiff) -> bool {
    (!ui.hide_viewed || !ui.viewed(n, &f.path)) && f.path.to_lowercase().contains(&ui.file_search.text.trim().to_lowercase())
}

pub(super) fn guided_step(ui: &PullRequestsUi, p: &PullRequest) -> Option<usize> {
    if p.files.get(ui.step).is_some_and(|f| matches(ui, p.number, f)) {
        Some(ui.step)
    } else {
        p.files.iter().position(|f| matches(ui, p.number, f))
    }
}

fn select_file(s: &mut State, n: u32, guided: bool, file_idx: usize) {
    if guided {
        s.prs_ui.step = file_idx;
    } else {
        s.prs_ui.focus_file = Some(file_idx);
        if let Some(f) = super::progress::pr(s, n).and_then(|p| p.files.get(file_idx)) {
            let path = f.path.clone();
            crate::views::review::selection::pick_file(s, &crate::guide::ReviewTarget::PullRequest(n), &path);
        }
    }
}

pub(super) fn view(s: &State, p: &PullRequest, k: &Kit) -> El {
    let m = colors();
    let ui = &s.prs_ui;
    let n = p.number;
    let total = p.files.len();
    let count = ui.count(n);
    let guided = ui.tab == PrTab::Guided;
    let step = guided_step(ui, p);
    let notes = ui.notes(n);

    let mut items: Vec<FileListItem> = Vec::new();
    let mut file_positions: Vec<(usize, usize)> = Vec::new();
    let mut directory: Option<&str> = None;
    let mut dir_seq = 0usize;
    for (i, f) in p.files.iter().enumerate().filter(|(_, f)| matches(ui, n, f)) {
        let (dir, name) = f.path.rsplit_once('/').unwrap_or(("", &f.path));
        if directory != Some(dir) {
            directory = Some(dir);
            let label = if dir.is_empty() { "Repository root" } else { dir };
            items.push(FileListItem::Dir {
                key: format!("prs/dir/{dir_seq}/{label}"),
                label: label.to_owned(),
            });
            dir_seq += 1;
        }
        let viewed = ui.viewed(n, &f.path);
        let selected = if guided { step == Some(i) } else { ui.focus_file == Some(i) };
        let has_notes = notes.iter().any(|note| note.line.path == f.path);
        let item_idx = items.len();
        file_positions.push((item_idx, i));
        items.push(FileListItem::File {
            file_idx: i,
            key: format!("prs/path/{i}"),
            path: f.path.clone(),
            name: name.to_owned(),
            adds: f.additions(),
            dels: f.deletions(),
            viewed,
            selected,
            has_notes,
        });
    }

    let files = if items.is_empty() {
        ui::list_body("prs/file-list", "Changed files").pt(4.0).child(
            text(if count == total && ui.hide_viewed {
                "All files reviewed"
            } else {
                "No matching files"
            })
            .font(ty::LABEL)
            .color(m.fg_muted)
            .padding(12.0),
        )
    } else {
        let mut keys_hasher = std::collections::hash_map::DefaultHasher::new();
        n.hash(&mut keys_hasher);
        items.len().hash(&mut keys_hasher);
        for item in &items {
            item.key().hash(&mut keys_hasher);
        }
        let keys_version = keys_hasher.finish();
        let item_count = items.len();
        let items_rc = Rc::new(items);
        let key_items = Rc::clone(&items_rc);
        let height_items = Rc::clone(&items_rc);
        let build_items = Rc::clone(&items_rc);
        let nav_items = Rc::clone(&items_rc);
        let nav_files = Rc::new(file_positions);
        let kit = k.clone();

        ui::pages_listbox("prs/file-list", "Changed files")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .px(8.0)
            .pt(4.0)
            .pb(8.0)
            .scroll(ScrollSpec::default())
            .child(
                col()
                    .key("prs/file-list/rows")
                    .w_full()
                    .min_w(0.0)
                    .gap(2.0)
                    .growth(GrowthSpec::default())
                    .virtual_rows(
                        item_count,
                        FILE_ROW_H,
                        move |_s: &State, idx: usize| Cow::Owned(key_items[idx].key().to_owned()),
                        move |_s: &State, idx: usize| {
                            let m = colors();
                            match &build_items[idx] {
                                FileListItem::Dir { key, label } => row()
                                    .key(key.clone())
                                    .w_full()
                                    .px(9.0)
                                    .h(DIR_ROW_H)
                                    .center_y()
                                    .gap(7.0)
                                    .child(rune::icon(&icons::FOLDER, 14.0).color(m.fg_faint))
                                    .child(
                                        text(label.clone())
                                            .font(ty::META_MONO)
                                            .color(m.fg_muted)
                                            .truncate()
                                            .shrink()
                                            .min_w(0.0),
                                    ),
                                FileListItem::File {
                                    file_idx,
                                    key,
                                    path,
                                    name,
                                    adds,
                                    dels,
                                    viewed,
                                    selected,
                                    has_notes,
                                } => {
                                    let i = *file_idx;
                                    let nav = Rc::clone(&nav_items);
                                    let files_nav = Rc::clone(&nav_files);
                                    let r = row()
                                        .key(key.clone())
                                        .w_full()
                                        .h(FILE_ROW_H)
                                        .px(8.0)
                                        .gap(7.0)
                                        .center_y()
                                        .label(path.clone())
                                        .help(path.clone())
                                        .child(
                                            Checkbox::new(*viewed)
                                                .label(format!("Mark {path} reviewed"))
                                                .hide_label()
                                                .on_toggle(move |s: &mut State| progress::toggle(s, n, i))
                                                .build(&kit)
                                                .key(format!("prs/viewed/{i}")),
                                        )
                                        .child(
                                            text(name.clone())
                                                .font(ty::LABEL_MEDIUM)
                                                .color(if *viewed { m.fg_muted } else { m.fg })
                                                .truncate()
                                                .grow(1.0)
                                                .shrink()
                                                .min_w(0.0),
                                        )
                                        .children(
                                            has_notes.then(|| rune::icon(&icons::MESSAGE_SQUARE, 13.0).color(m.warning)),
                                        )
                                        .child(crate::views::diff::stats(*adds, *dels));
                                    ui::pages_list_option(r, &kit, *selected)
                                        .press_on_return()
                                        .on_key(move |s: &mut State, ev: &KeyEvent, tx: &mut Tx| {
                                            if ev.mods.cmd || ev.mods.ctrl || ev.mods.alt || files_nav.is_empty() {
                                                return false;
                                            }
                                            let pos = files_nav.iter().position(|&(_, fi)| fi == i).unwrap_or(0);
                                            let next = match ev.key {
                                                Key::Home => 0,
                                                Key::End => files_nav.len() - 1,
                                                Key::Up => (pos + files_nav.len() - 1) % files_nav.len(),
                                                Key::Down => (pos + 1) % files_nav.len(),
                                                Key::PageUp => pos.saturating_sub(10),
                                                Key::PageDown => (pos + 10).min(files_nav.len() - 1),
                                                _ => return false,
                                            };
                                            let (next_item_idx, next_file_idx) = files_nav[next];
                                            let target = nav[next_item_idx].key().to_owned();
                                            select_file(s, n, guided, next_file_idx);
                                            tx.scroll_into_view(target.clone());
                                            tx.focus_when_shown(target, true);
                                            true
                                        })
                                        .on_press(move |s: &mut State| select_file(s, n, guided, i))
                                }
                            }
                        },
                    )
                    .virtual_row_heights(move |_s: &State, idx: usize| Some(height_items[idx].height()))
                    .virtual_rows_version(keys_version)
                    .virtual_overscan(0.75, 0.35),
            )
    };
    let search = TextInput::new(&ui.file_search)
        .placeholder("Find a file…")
        .label("Search file paths")
        .leading_icon(&icons::SEARCH)
        .width(None)
        .clear_button()
        .on_edit(|s: &mut State| &mut s.prs_ui.file_search)
        .on_change(|s: &mut State, _: &mut rune::Tx| s.prs_ui.focus_file = None)
        .build(k)
        .key("prs/file-search");
    let fraction = count as f32 / total.max(1) as f32;
    let progress = col()
        .w_full()
        .gap(10.0)
        .px(14.0)
        .py(14.0)
        .child(
            row()
                .w_full()
                .center_y()
                .gap(8.0)
                .child(text("Changed files").font(ty::H2).color(m.fg))
                .child(spacer())
                .child(text(format!("{count} / {total} reviewed")).font(ty::META).color(if count == total {
                    m.success
                } else {
                    m.fg_muted
                })),
        )
        .child(
            row()
                .h(4.0)
                .w_full()
                .radius(2.0)
                .fill(m.muted)
                .children((count > 0).then(|| row().h(4.0).radius(2.0).w_frac(fraction).fill(m.success))),
        )
        .child(search)
        .child(
            row()
                .w_full()
                .center_y()
                .child(
                    Checkbox::new(ui.hide_viewed)
                        .label("Hide reviewed")
                        .on_toggle(|s: &mut State| {
                            s.prs_ui.hide_viewed = !s.prs_ui.hide_viewed;
                            s.prs_ui.focus_file = None;
                        })
                        .build(k)
                        .key("prs/hide-viewed"),
                )
                .child(spacer())
                .child(
                    Button::new("Show all")
                        .variant(ButtonVariant::Ghost)
                        .disabled(!ui.hide_viewed && ui.file_search.text.is_empty() && ui.focus_file.is_none() && !guided)
                        .on_press(|s: &mut State| {
                            s.prs_ui.file_search.clear();
                            s.prs_ui.hide_viewed = false;
                            s.prs_ui.focus_file = None;
                            s.prs_ui.tab = PrTab::Files;
                        })
                        .build(k)
                        .key("prs/show-all"),
                ),
        );
    col()
        .key("prs/navigation")
        .w(size::LIST_W)
        .h_full()
        .min_h(0.0)
        .fill(m.pane)
        .border_sides([0.0, 1.0, 0.0, 0.0], m.border)
        .child(
            ui::list_header("prs/back-row")
                .px(8.0)
                .child(
                    Button::new(if guided {
                        format!("Back to #{n}")
                    } else {
                        super::current_filter(s).unwrap_or(PrFilter::All).label().to_owned()
                    })
                    .icon(&crate::views::review::shell_header::CHEVRON_LEFT)
                    .variant(ButtonVariant::Ghost)
                    .on_press(move |s: &mut State| {
                        s.prs_ui.tab = if guided {
                            s.prs_ui.guide_origin.take().unwrap_or_default()
                        } else {
                            PrTab::Conversation
                        }
                    })
                    .build(k)
                    .key("prs/back"),
                )
                .child(spacer())
                .children((!guided).then(|| text(format!("#{n}")).font(ty::META_MONO).color(m.fg_muted).mr(8.0))),
        )
        .child(progress)
        .child(files)
}
